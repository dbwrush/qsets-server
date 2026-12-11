import { test } from "node:test";
import assert from "node:assert/strict";
import { CHARTS, niceCeiling, segments } from "../static/stats.mjs";

test("rounds the top of a graph up to a tidy number", () => {
  assert.deepEqual([0, 0.7, 3, 14, 100, 101].map(niceCeiling), [1, 1, 5, 20, 100, 200]);
});

test("breaks a line where samples are missing", () => {
  const at = minute => ({ at: new Date(Date.UTC(2026, 0, 1, 0, minute)).toISOString() });
  const parts = segments([at(0), at(5), at(30), at(35)], 5 * 60e3);
  assert.deepEqual(parts.map(part => part.length), [2, 2]);
});
test("every chart reads fields the API sends", () => {
  const point = {
    at: "2026-01-01T00:00:00Z", cpu_avg: 1, cpu_max: 2, app_cpu_avg: 0.1, app_cpu_max: 0.2,
    mem_used_avg: 3, mem_used_max: 4, mem_total_bytes: 5, app_mem_avg: 6, app_mem_max: 7,
    disk_used_bytes: 8, disk_total_bytes: 9, db_size_bytes: 10, visitors_avg: 1, visitors_max: 2,
    requests_avg: 3, requests_max: 4, server_errors: 0,
  };
  const summary = {
    samples: 1, cpu_avg: 1, cpu_max: 2, app_cpu_avg: 0.1, app_cpu_max: 0.2, mem_used_avg: 3,
    mem_used_max: 4, app_mem_avg: 6, app_mem_max: 7, visitors_avg: 1, visitors_max: 2,
    requests_avg: 3, requests_max: 4, requests_total: 12, server_errors_total: 0, cpu_now: 1,
    app_cpu_now: 0.1, mem_used_now: 3, app_mem_now: 6, disk_used_now: 8, disk_total_now: 9,
    db_size_now: 10, visitors_now: 1,
  };
  for (const chart of CHARTS) {
    assert.equal(typeof chart.title("24h"), "string");
    if (chart.max) assert.ok(Number.isFinite(chart.max(point)));
    for (const [name, onPoint, overall] of chart.lines) {
      assert.ok(Number.isFinite(overall(summary)), `${chart.title("7d")}: ${name} summary`);
      if (onPoint) assert.ok(Number.isFinite(onPoint(point)), `${chart.title("7d")}: ${name} point`);
    }
    if (chart.note) assert.equal(typeof chart.note(summary), "string");
  }
});
