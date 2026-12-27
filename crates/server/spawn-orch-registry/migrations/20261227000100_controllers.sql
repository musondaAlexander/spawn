-- Controllers that joined this server by its number (server edition).
-- HUMAN-EYES PATH. Migrations are append-only: never edit this file.
--
-- An approved controller acts as a user of its own through an API token of
-- its own. That token's secret is thrown away when it is made: the
-- controller proves its key instead. Revoking the token ends its sessions.

CREATE TABLE controllers (
  controller_id TEXT    PRIMARY KEY,
  pubkey        BLOB    NOT NULL UNIQUE CHECK (length(pubkey) = 32),
  who           TEXT    NOT NULL,
  machine       TEXT    NOT NULL,
  status        TEXT    NOT NULL CHECK (status IN ('pending', 'active', 'removed')),
  user_id       TEXT    REFERENCES users (user_id),
  token_id      TEXT    REFERENCES api_tokens (token_id),
  created_at    INTEGER NOT NULL,
  decided_at    INTEGER,
  -- Only an approved controller can act, and only as somebody.
  CHECK ((status = 'active') = (token_id IS NOT NULL)),
  CHECK (token_id IS NULL OR user_id IS NOT NULL)
) STRICT;

CREATE INDEX controllers_status ON controllers (status);
CREATE INDEX controllers_user ON controllers (user_id);
CREATE INDEX controllers_token ON controllers (token_id);

-- Nothing goes back to waiting: a person decides, and can change their mind
-- (removed→active), but a removed controller cannot ask again by itself.
CREATE TRIGGER controllers_status_transition BEFORE UPDATE OF status ON controllers
WHEN NEW.status <> OLD.status AND NEW.status = 'pending'
BEGIN
  SELECT RAISE(ABORT, 'illegal controller status transition');
END;
