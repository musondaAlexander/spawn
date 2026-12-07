-- Append-only, hash-chained audit log (SPAWN.md §7, §10; docs/audit.md).
-- HUMAN-EYES PATH. Migrations are append-only: never edit this file.
--
-- `subject` is what the action was done to (a node, token or user id).
-- `node_id` repeats it for node actions so `spawn audit --node` is one index
-- lookup. There is deliberately no foreign key: audit history must outlive
-- the rows it describes and must never block their removal.
CREATE TABLE audit (
  seq       INTEGER PRIMARY KEY AUTOINCREMENT,
  at        INTEGER NOT NULL,
  actor     TEXT    NOT NULL CHECK (actor <> ''),
  action    TEXT    NOT NULL CHECK (action <> ''),
  subject   TEXT    NOT NULL CHECK (subject <> ''),
  node_id   TEXT,
  reason    TEXT,
  detail    TEXT    NOT NULL CHECK (json_valid(detail) AND json_type(detail) = 'object'),
  prev_hash BLOB    NOT NULL CHECK (length(prev_hash) = 32),
  hash      BLOB    NOT NULL UNIQUE CHECK (length(hash) = 32)
) STRICT;

CREATE INDEX audit_node_seq  ON audit (node_id, seq) WHERE node_id IS NOT NULL;
CREATE INDEX audit_actor_seq ON audit (actor, seq);
CREATE INDEX audit_at        ON audit (at);

-- Accidental changes fail loudly. Deliberate tampering with the file is what
-- the hash chain (verified by `spawn audit --verify`, S10) detects.
CREATE TRIGGER audit_no_update BEFORE UPDATE ON audit
BEGIN
  SELECT RAISE(ABORT, 'audit is append-only');
END;

CREATE TRIGGER audit_no_delete BEFORE DELETE ON audit
BEGIN
  SELECT RAISE(ABORT, 'audit is append-only');
END;
