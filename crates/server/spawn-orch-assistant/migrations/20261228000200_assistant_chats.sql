-- Conversations with the assistant. HUMAN-EYES PATH: they hold what commands
-- printed, which can be private. Each belongs to one person, who can delete
-- it; nobody else is shown it.
-- Migrations are append-only: never edit this file, add a new one.

CREATE TABLE assistant_chats (
  chat_id    TEXT    PRIMARY KEY,
  user_id    TEXT    NOT NULL REFERENCES users (user_id),
  title      TEXT    NOT NULL CHECK (title <> ''),
  -- The model that was asked last. It may have been removed since.
  model_id   TEXT    NOT NULL,
  -- How the last turn ended, if there is something to say about it.
  note       TEXT,
  -- The assistant works on it now. Still 1 after a start: it was cut off.
  working    INTEGER NOT NULL DEFAULT 0 CHECK (working IN (0, 1)),
  created_at INTEGER NOT NULL,
  updated_at INTEGER NOT NULL
) STRICT;

CREATE INDEX assistant_chats_user ON assistant_chats (user_id, updated_at);

CREATE TABLE assistant_messages (
  chat_id TEXT    NOT NULL REFERENCES assistant_chats (chat_id) ON DELETE CASCADE,
  place   INTEGER NOT NULL CHECK (place >= 0),
  body    TEXT    NOT NULL CHECK (json_valid(body)),
  PRIMARY KEY (chat_id, place)
) STRICT, WITHOUT ROWID;
