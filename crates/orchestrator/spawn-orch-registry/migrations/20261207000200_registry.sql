-- Registry tables (SPAWN.md §5, §10; PLAN.md §4). HUMAN-EYES PATH.
-- Migrations are append-only: never edit this file, add a new one.

-- Domain vocabulary is data (AGENT.md §1.2, DECISIONS "lookup tables").
CREATE TABLE device_types (
  device_type TEXT    PRIMARY KEY CHECK (device_type <> ''),
  label       TEXT    NOT NULL,
  sort        INTEGER NOT NULL DEFAULT 0
) STRICT;

INSERT INTO device_types (device_type, label, sort) VALUES
  ('laptop',        'Laptop',          10),
  ('desktop',       'Desktop',         20),
  ('server',        'Server',          30),
  ('vm',            'Virtual machine', 40),
  ('firmware_host', 'Firmware host',   50);

CREATE TABLE purposes (
  purpose     TEXT PRIMARY KEY CHECK (purpose <> ''),
  label       TEXT NOT NULL,
  description TEXT NOT NULL DEFAULT ''
) STRICT;

INSERT INTO purposes (purpose, label, description) VALUES
  ('support', 'Support',         'A staff machine supported remotely'),
  ('dev',     'Development',     'A developer or build machine'),
  ('vm',      'Virtual machine', 'A build or test virtual machine');

CREATE TABLE sites (
  site_id TEXT PRIMARY KEY CHECK (site_id <> ''),
  name    TEXT NOT NULL UNIQUE
) STRICT;

-- Roles are authorisation (code), not vocabulary.
CREATE TABLE users (
  user_id     TEXT    PRIMARY KEY,
  name        TEXT    NOT NULL UNIQUE,
  role        TEXT    NOT NULL CHECK (role IN ('admin', 'technician', 'viewer')),
  totp_secret BLOB,
  created_at  INTEGER NOT NULL
) STRICT;

-- Only the SHA-256 of a token is stored (guard G3).
CREATE TABLE api_tokens (
  token_id   TEXT    PRIMARY KEY,
  token_hash BLOB    NOT NULL UNIQUE CHECK (length(token_hash) = 32),
  user_id    TEXT    NOT NULL REFERENCES users (user_id),
  scopes     TEXT    NOT NULL CHECK (json_valid(scopes) AND json_type(scopes) = 'array'),
  created_at INTEGER NOT NULL,
  expires_at INTEGER,
  revoked_at INTEGER
) STRICT;

CREATE INDEX api_tokens_user ON api_tokens (user_id);

CREATE TABLE nodes (
  node_id       TEXT    PRIMARY KEY,
  display_name  TEXT    NOT NULL,
  alias         TEXT    NOT NULL UNIQUE,
  owner         TEXT,
  role          TEXT,
  site_id       TEXT    REFERENCES sites (site_id),
  device_type   TEXT    REFERENCES device_types (device_type),
  purpose       TEXT    REFERENCES purposes (purpose),
  hostname      TEXT    NOT NULL,
  os            TEXT    NOT NULL,
  arch          TEXT    NOT NULL,
  agent_ver     TEXT    NOT NULL,
  pubkey        BLOB    NOT NULL UNIQUE CHECK (length(pubkey) = 32),
  hw_fp         BLOB    CHECK (hw_fp IS NULL OR length(hw_fp) = 32),
  status        TEXT    NOT NULL CHECK (status IN ('pending', 'active', 'revoked')),
  identity_flag INTEGER NOT NULL DEFAULT 0 CHECK (identity_flag IN (0, 1)),
  created_at    INTEGER NOT NULL,
  approved_at   INTEGER,
  revoked_at    INTEGER,
  last_seen     INTEGER,
  -- An active node has been classified (pre-filled token or approval).
  CHECK (status <> 'active' OR (device_type IS NOT NULL AND purpose IS NOT NULL))
) STRICT;

CREATE INDEX nodes_status ON nodes (status);
CREATE INDEX nodes_site ON nodes (site_id);

-- Guard G5 at the database level: only pending→active, pending→revoked and
-- active→revoked. Revoked is terminal.
CREATE TRIGGER nodes_status_transition BEFORE UPDATE OF status ON nodes
WHEN NOT (
  NEW.status = OLD.status
  OR (OLD.status = 'pending' AND NEW.status IN ('active', 'revoked'))
  OR (OLD.status = 'active' AND NEW.status = 'revoked')
)
BEGIN
  SELECT RAISE(ABORT, 'illegal node status transition');
END;

CREATE TABLE node_tags (
  node_id TEXT NOT NULL REFERENCES nodes (node_id) ON DELETE CASCADE,
  key     TEXT NOT NULL,
  value   TEXT NOT NULL,
  PRIMARY KEY (node_id, key)
) STRICT;

CREATE INDEX node_tags_key_value ON node_tags (key, value);

-- One-time enrolment tokens. A token is pre-filled when it names the node
-- (display name, device type and purpose together), else generic.
CREATE TABLE enroll_tokens (
  token_id             TEXT    PRIMARY KEY,
  token_hash           BLOB    NOT NULL UNIQUE CHECK (length(token_hash) = 32),
  created_by           TEXT    NOT NULL REFERENCES users (user_id),
  created_at           INTEGER NOT NULL,
  expires_at           INTEGER NOT NULL,
  prefill_display_name TEXT,
  prefill_alias        TEXT,
  prefill_owner        TEXT,
  prefill_role         TEXT,
  prefill_site_id      TEXT    REFERENCES sites (site_id),
  prefill_device_type  TEXT    REFERENCES device_types (device_type),
  prefill_purpose      TEXT    REFERENCES purposes (purpose),
  prefill_tags         TEXT    NOT NULL DEFAULT '{}'
                               CHECK (json_valid(prefill_tags) AND json_type(prefill_tags) = 'object'),
  used_at              INTEGER,
  used_by              TEXT    REFERENCES nodes (node_id),
  CHECK ((prefill_display_name IS NULL) = (prefill_device_type IS NULL)),
  CHECK ((prefill_display_name IS NULL) = (prefill_purpose IS NULL)),
  CHECK ((used_at IS NULL) = (used_by IS NULL))
) STRICT;

CREATE INDEX enroll_tokens_used_by ON enroll_tokens (used_by);
CREATE INDEX enroll_tokens_created_by ON enroll_tokens (created_by);
