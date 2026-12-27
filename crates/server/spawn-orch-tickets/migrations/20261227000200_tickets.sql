-- Tickets: people at computers asking for help. HUMAN-EYES PATH.
-- Migrations are append-only: never edit this file, add a new one.

CREATE TABLE tickets (
  ticket_id  TEXT    PRIMARY KEY,
  number     INTEGER NOT NULL UNIQUE CHECK (number > 0),
  node_id    TEXT    NOT NULL REFERENCES nodes (node_id),
  status     TEXT    NOT NULL CHECK (status IN ('open', 'in_progress', 'closed')),
  opened_at  INTEGER NOT NULL,
  updated_at INTEGER NOT NULL,
  taken_by   TEXT    REFERENCES users (user_id),
  closed_at  INTEGER,
  -- A user id, or the node id when the person at the computer closed it.
  closed_by  TEXT,
  CHECK ((status = 'closed') = (closed_at IS NOT NULL)),
  CHECK ((closed_at IS NULL) = (closed_by IS NULL)),
  CHECK (status <> 'in_progress' OR taken_by IS NOT NULL)
) STRICT;

CREATE INDEX tickets_status ON tickets (status, updated_at);
CREATE INDEX tickets_node ON tickets (node_id, number);
CREATE INDEX tickets_taken_by ON tickets (taken_by);
-- One conversation at a time for each computer.
CREATE UNIQUE INDEX tickets_one_open ON tickets (node_id) WHERE status <> 'closed';

-- open→in_progress, open→closed and in_progress→closed. Closed is terminal.
CREATE TRIGGER tickets_status_transition BEFORE UPDATE OF status ON tickets
WHEN NOT (
  NEW.status = OLD.status
  OR (OLD.status = 'open' AND NEW.status IN ('in_progress', 'closed'))
  OR (OLD.status = 'in_progress' AND NEW.status = 'closed')
)
BEGIN
  SELECT RAISE(ABORT, 'illegal ticket status transition');
END;

CREATE TABLE ticket_messages (
  message_id INTEGER PRIMARY KEY AUTOINCREMENT,
  ticket_id  TEXT    NOT NULL REFERENCES tickets (ticket_id),
  -- NULL: the person at the computer.
  user_id    TEXT    REFERENCES users (user_id),
  text       TEXT    NOT NULL CHECK (text <> ''),
  at         INTEGER NOT NULL
) STRICT;

CREATE INDEX ticket_messages_ticket ON ticket_messages (ticket_id, message_id);
CREATE INDEX ticket_messages_user ON ticket_messages (user_id);
