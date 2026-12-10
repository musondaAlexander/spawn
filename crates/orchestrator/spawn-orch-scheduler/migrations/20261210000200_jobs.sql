-- Jobs and their per-node results, owned by the scheduler (SPAWN.md §10).
-- node_id is the registry's id, without a foreign key: modules never depend
-- on each other's tables (PLAN.md §4). Environment values are never
-- stored: they may hold secrets.

CREATE TABLE jobs (
  job_id      TEXT    PRIMARY KEY,
  actor       TEXT    NOT NULL,
  api_token   TEXT,
  selector    TEXT    NOT NULL,
  kind        TEXT    NOT NULL CHECK (kind IN ('exec')),
  command     TEXT    NOT NULL,
  shell       TEXT    NOT NULL,
  cwd         TEXT,
  timeout_s   INTEGER NOT NULL CHECK (timeout_s > 0),
  -- Tier 3 ("unclassified") until the policy engine (S9) classifies commands.
  tier        INTEGER NOT NULL CHECK (tier BETWEEN 0 AND 4),
  policy_rule TEXT,
  created_at  INTEGER NOT NULL
) STRICT;

CREATE INDEX jobs_created_at ON jobs (created_at);

CREATE TABLE job_results (
  job_id       TEXT    NOT NULL REFERENCES jobs (job_id),
  node_id      TEXT    NOT NULL,
  status       TEXT    NOT NULL
               CHECK (status IN ('running', 'ok', 'failed', 'timeout', 'cancelled', 'offline', 'lost')),
  exit_code    INTEGER,
  duration_ms  INTEGER,
  started_at   INTEGER NOT NULL,
  finished_at  INTEGER,
  stdout_bytes INTEGER NOT NULL DEFAULT 0,
  stderr_bytes INTEGER NOT NULL DEFAULT 0,
  truncated    INTEGER NOT NULL DEFAULT 0 CHECK (truncated IN (0, 1)),
  stdout_ref   TEXT,
  stderr_ref   TEXT,
  PRIMARY KEY (job_id, node_id),
  CHECK ((status = 'running') = (finished_at IS NULL))
) STRICT;

CREATE INDEX job_results_node ON job_results (node_id, started_at);
