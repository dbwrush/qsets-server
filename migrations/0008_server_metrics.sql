-- One row per sample of server health, taken about once a minute, for the admin stats graphs.
-- Holds counts only: nothing here identifies a visitor.
CREATE TABLE IF NOT EXISTS server_metrics (
    sampled_at      TIMESTAMPTZ PRIMARY KEY DEFAULT NOW(),
    cpu_percent     REAL    NOT NULL,
    app_cpu_percent REAL    NOT NULL,
    mem_used_bytes  BIGINT  NOT NULL,
    mem_total_bytes BIGINT  NOT NULL,
    app_mem_bytes   BIGINT  NOT NULL,
    disk_used_bytes BIGINT  NOT NULL,
    disk_total_bytes BIGINT NOT NULL,
    db_size_bytes   BIGINT  NOT NULL,
    active_visitors INTEGER NOT NULL,
    requests        INTEGER NOT NULL,
    server_errors   INTEGER NOT NULL
);