CREATE TABLE users (
  id            INTEGER PRIMARY KEY,
  role          TEXT NOT NULL CHECK (role IN ('owner', 'author')),
  username      TEXT NOT NULL UNIQUE COLLATE NOCASE,
  email         TEXT NOT NULL DEFAULT '' COLLATE NOCASE,
  name          TEXT NOT NULL,
  slug          TEXT NOT NULL DEFAULT '',
  bio           TEXT NOT NULL DEFAULT '',
  avatar_id     INTEGER REFERENCES media (id) ON DELETE SET NULL,
  password_hash TEXT NOT NULL DEFAULT '',
  totp_secret   TEXT,
  totp_on       INTEGER NOT NULL DEFAULT 0,
  totp_step     INTEGER NOT NULL DEFAULT 0,
  created_at    INTEGER NOT NULL DEFAULT 0
);

INSERT INTO users (id, role, username, email, name, password_hash, totp_secret, totp_on, totp_step)
SELECT 1, 'owner', username,
       coalesce((SELECT value FROM settings WHERE key = 'email'), ''),
       coalesce((SELECT nullif(value, '') FROM settings WHERE key = 'name'), username),
       password_hash, totp_secret, totp_on, totp_step
FROM admin;

DROP TABLE admin;

ALTER TABLE sessions ADD COLUMN user_id INTEGER NOT NULL DEFAULT 1;
ALTER TABLE recovery_codes ADD COLUMN user_id INTEGER NOT NULL DEFAULT 1;
ALTER TABLE posts ADD COLUMN author_id INTEGER NOT NULL DEFAULT 1;
ALTER TABLE activity ADD COLUMN user_id INTEGER NOT NULL DEFAULT 0;
CREATE INDEX posts_by_author ON posts (author_id, status, published_at DESC);

CREATE TABLE tokens (
  token_hash TEXT PRIMARY KEY,
  user_id    INTEGER NOT NULL REFERENCES users (id) ON DELETE CASCADE,
  kind       TEXT NOT NULL CHECK (kind IN ('reset', 'invite')),
  expires_at INTEGER NOT NULL
) WITHOUT ROWID;
