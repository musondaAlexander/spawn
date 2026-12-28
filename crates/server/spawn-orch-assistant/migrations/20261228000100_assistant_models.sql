-- The models the assistant can use. HUMAN-EYES PATH: `api_key` is a secret.
-- It stays in this database, whose folder only the service and administrators
-- can open, and is never listed, logged or audited.
-- Migrations are append-only: never edit this file, add a new one.

CREATE TABLE assistant_models (
  model_id   TEXT    PRIMARY KEY,
  name       TEXT    NOT NULL UNIQUE COLLATE NOCASE CHECK (name <> ''),
  address    TEXT    NOT NULL CHECK (address <> ''),
  model      TEXT    NOT NULL,
  api_key    TEXT    CHECK (api_key <> ''),
  created_at INTEGER NOT NULL,
  created_by TEXT    NOT NULL REFERENCES users (user_id)
) STRICT;

CREATE INDEX assistant_models_created_by ON assistant_models (created_by);
