//! Server health sampling for the admin stats page. Only counts are stored: visitor keys live
//! in memory for one sample interval and are then dropped.

use std::{
    collections::{hash_map::RandomState, HashSet},
    hash::BuildHasher,
    path::Path,
    sync::{Arc, Mutex},
    time::Duration,
};

use chrono::{DateTime, Utc};
use serde::Serialize;

use sqlx::PgPool;
use sysinfo::{Disks, Pid, ProcessRefreshKind, ProcessesToUpdate, System};

const SAMPLE_INTERVAL: Duration = Duration::from_secs(60);
const RETENTION_DAYS: i32 = 30;

/// What has happened since the last sample.
#[derive(Default)]
struct Window {
    visitors: HashSet<u64>,
    requests: i32,
    server_errors: i32,
}

#[derive(Default)]
pub struct Activity {
    /// Randomly seeded, so visitor keys mean nothing outside this process.
    hasher: RandomState,
    window: Mutex<Window>,
}

impl Activity {
    /// Counts one request. `visitor` is whatever tells one visitor from another.
    pub fn record(&self, visitor: &str, server_error: bool) {
        let key = self.hasher.hash_one(visitor);
        let mut window = self.window.lock().unwrap_or_else(|e| e.into_inner());
        window.visitors.insert(key);
        window.requests = window.requests.saturating_add(1);
        if server_error {
            window.server_errors = window.server_errors.saturating_add(1);
        }
    }

    /// Returns `(active visitors, requests, server errors)` and starts a new window.
    pub fn drain(&self) -> (i32, i32, i32) {
        let window = std::mem::take(&mut *self.window.lock().unwrap_or_else(|e| e.into_inner()));
        let visitors = i32::try_from(window.visitors.len()).unwrap_or(i32::MAX);
        (visitors, window.requests, window.server_errors)
    }
}

struct Machine {
    system: System,
    pid: Pid,
}

struct Reading {
    cpu_percent: f32,
    app_cpu_percent: f32,
    mem_used: i64,
    mem_total: i64,
    app_mem: i64,
    disk_used: i64,
    disk_total: i64,
}

fn bytes(value: u64) -> i64 {
    i64::try_from(value).unwrap_or(i64::MAX)
}

impl Machine {
    fn new() -> Self {
        let mut machine = Self {
            system: System::new(),
            pid: Pid::from_u32(std::process::id()),
        };
        // CPU use is measured between two refreshes, so take a starting point now.
        machine.read();
        machine
    }

    fn read(&mut self) -> Reading {
        self.system.refresh_cpu_usage();
        self.system.refresh_memory();
        self.system.refresh_processes_specifics(
            ProcessesToUpdate::Some(&[self.pid]),
            true,
            ProcessRefreshKind::nothing().with_cpu().with_memory(),
        );
        let cores = self.system.cpus().len().max(1) as f32;
        let process = self.system.process(self.pid);
        let (disk_used, disk_total) = disk_usage();
        Reading {
            cpu_percent: self.system.global_cpu_usage(),
            // sysinfo counts one full core as 100; scale to a share of the whole machine.
            app_cpu_percent: process.map_or(0.0, |p| p.cpu_usage() / cores),
            mem_used: bytes(self.system.used_memory()),
            mem_total: bytes(self.system.total_memory()),
            app_mem: bytes(process.map_or(0, |p| p.memory())),
            disk_used,
            disk_total,
        }
    }
}

/// `(used, total)` bytes of the filesystem holding the working directory.
fn disk_usage() -> (i64, i64) {
    let here = std::env::current_dir().unwrap_or_else(|_| Path::new("/").to_path_buf());
    let disks = Disks::new_with_refreshed_list();
    disks
        .list()
        .iter()
        .filter(|disk| here.starts_with(disk.mount_point()))
        .max_by_key(|disk| disk.mount_point().as_os_str().len())
        .map_or((0, 0), |disk| {
            let total = disk.total_space();
            (
                bytes(total.saturating_sub(disk.available_space())),
                bytes(total),
            )
        })
}

async fn store(pool: &PgPool, reading: Reading, activity: &Activity) -> Result<(), sqlx::Error> {
    let (visitors, requests, server_errors) = activity.drain();
    sqlx::query(
        "INSERT INTO server_metrics (cpu_percent, app_cpu_percent, mem_used_bytes,
             mem_total_bytes, app_mem_bytes, disk_used_bytes, disk_total_bytes, db_size_bytes,
             active_visitors, requests, server_errors)
         VALUES ($1, $2, $3, $4, $5, $6, $7, pg_database_size(current_database()), $8, $9, $10)",
    )
    .bind(reading.cpu_percent)
    .bind(reading.app_cpu_percent)
    .bind(reading.mem_used)
    .bind(reading.mem_total)
    .bind(reading.app_mem)
    .bind(reading.disk_used)
    .bind(reading.disk_total)
    .bind(visitors)
    .bind(requests)
    .bind(server_errors)
    .execute(pool)
    .await?;
    sqlx::query("DELETE FROM server_metrics WHERE sampled_at < NOW() - make_interval(days => $1)")
        .bind(RETENTION_DAYS)
        .execute(pool)
        .await?;
    Ok(())
}

/// How far back a stats graph reaches.
#[derive(Debug, Clone, Copy)]
pub enum Range {
    Day,
    Week,
    Month,
}

impl Range {
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "24h" => Some(Self::Day),
            "7d" => Some(Self::Week),
            "30d" => Some(Self::Month),
            _ => None,
        }
    }

    /// `(hours covered, seconds per graph point)`, chosen to give about 300 points.
    fn span(self) -> (i32, i32) {
        match self {
            Self::Day => (24, 5 * 60),
            Self::Week => (7 * 24, 30 * 60),
            Self::Month => (30 * 24, 2 * 60 * 60),
        }
    }
}

/// The samples falling in one slice of time, summarised.
#[derive(Debug, Serialize, sqlx::FromRow)]
pub struct Point {
    pub at: DateTime<Utc>,
    pub cpu_avg: f64,
    pub cpu_max: f32,
    pub app_cpu_avg: f64,
    pub mem_used_bytes: i64,
    pub mem_total_bytes: i64,
    pub app_mem_bytes: i64,
    pub disk_used_bytes: i64,
    pub disk_total_bytes: i64,
    pub db_size_bytes: i64,
    pub visitors_avg: f64,
    pub visitors_max: i32,
    pub requests: i64,
    pub server_errors: i64,
}

/// Graph points for `range`, oldest first. Times with no samples have no point.
pub async fn history(pool: &PgPool, range: Range) -> Result<Vec<Point>, sqlx::Error> {
    let (hours, bucket_seconds) = range.span();
    sqlx::query_as::<_, Point>(
        "SELECT date_bin(make_interval(secs => $1), sampled_at, TIMESTAMPTZ '2000-01-01') AS at,
                AVG(cpu_percent) AS cpu_avg,
                MAX(cpu_percent) AS cpu_max,
                AVG(app_cpu_percent) AS app_cpu_avg,
                AVG(mem_used_bytes)::BIGINT AS mem_used_bytes,
                MAX(mem_total_bytes) AS mem_total_bytes,
                MAX(app_mem_bytes) AS app_mem_bytes,
                MAX(disk_used_bytes) AS disk_used_bytes,
                MAX(disk_total_bytes) AS disk_total_bytes,
                MAX(db_size_bytes) AS db_size_bytes,
                AVG(active_visitors)::FLOAT8 AS visitors_avg,
                MAX(active_visitors) AS visitors_max,
                SUM(requests) AS requests,
                SUM(server_errors) AS server_errors
         FROM server_metrics
         WHERE sampled_at >= NOW() - make_interval(hours => $2)
         GROUP BY 1
         ORDER BY 1",
    )
    .bind(f64::from(bucket_seconds))
    .bind(hours)
    .fetch_all(pool)
    .await
}

/// Samples the server once a minute for as long as the process runs.
pub async fn run(pool: PgPool, activity: Arc<Activity>) {
    let mut machine = Machine::new();
    let mut interval = tokio::time::interval_at(
        tokio::time::Instant::now() + SAMPLE_INTERVAL,
        SAMPLE_INTERVAL,
    );
    loop {
        interval.tick().await;
        let reading = machine.read();
        if let Err(error) = store(&pool, reading, &activity).await {
            tracing::warn!(error = %error, "failed to record server metrics");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_each_visitor_once_per_window() {
        let activity = Activity::default();
        activity.record("a", false);
        activity.record("a", true);
        activity.record("b", false);
        assert_eq!(activity.drain(), (2, 3, 1));
        assert_eq!(activity.drain(), (0, 0, 0));
    }

    #[test]
    fn reads_the_machine() {
        let reading = Machine::new().read();
        assert!(reading.mem_total > 0 && reading.app_mem > 0);
        assert!(reading.disk_total > 0);
    }
}
