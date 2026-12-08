-- A post's language ('' follows the site) and the same post in the other language.
ALTER TABLE posts ADD COLUMN lang TEXT NOT NULL DEFAULT '';
ALTER TABLE posts ADD COLUMN twin_id INTEGER REFERENCES posts (id) ON DELETE SET NULL;
-- When subscribers were told about a post. Everything already live counts as told.
ALTER TABLE posts ADD COLUMN announced_at INTEGER NOT NULL DEFAULT 0;
UPDATE posts SET announced_at = published_at
WHERE status = 'published' AND published_at <= CAST(strftime('%s', 'now') AS INTEGER);

CREATE TABLE revisions (
  id       INTEGER PRIMARY KEY,
  post_id  INTEGER NOT NULL REFERENCES posts (id) ON DELETE CASCADE,
  user_id  INTEGER NOT NULL DEFAULT 0,
  saved_at INTEGER NOT NULL,
  title    TEXT NOT NULL,
  summary  TEXT NOT NULL,
  body_md  TEXT NOT NULL
);
CREATE INDEX revisions_by_post ON revisions (post_id, id DESC);

-- What the editor kept while someone was typing. post_id 0 is a post not saved yet.
CREATE TABLE autosaves (
  user_id  INTEGER NOT NULL REFERENCES users (id) ON DELETE CASCADE,
  post_id  INTEGER NOT NULL,
  kind     TEXT NOT NULL,
  saved_at INTEGER NOT NULL,
  title    TEXT NOT NULL,
  summary  TEXT NOT NULL,
  body_md  TEXT NOT NULL,
  PRIMARY KEY (user_id, post_id, kind)
) WITHOUT ROWID;

CREATE TABLE subscribers (
  id           INTEGER PRIMARY KEY,
  email        TEXT NOT NULL UNIQUE COLLATE NOCASE,
  created_at   INTEGER NOT NULL,
  asked_at     INTEGER NOT NULL,
  confirmed_at INTEGER NOT NULL DEFAULT 0
);

CREATE TABLE passkeys (
  id            INTEGER PRIMARY KEY,
  user_id       INTEGER NOT NULL REFERENCES users (id) ON DELETE CASCADE,
  credential_id TEXT NOT NULL UNIQUE,
  public_key    BLOB NOT NULL,
  sign_count    INTEGER NOT NULL DEFAULT 0,
  name          TEXT NOT NULL,
  created_at    INTEGER NOT NULL,
  used_at       INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX passkeys_by_user ON passkeys (user_id);

-- Page views by day, counted without cookies. `day` is days since 1970 in site time.
CREATE TABLE views (
  day  INTEGER NOT NULL,
  path TEXT NOT NULL,
  hits INTEGER NOT NULL,
  PRIMARY KEY (day, path)
) WITHOUT ROWID;

CREATE TABLE referrers (
  day  INTEGER NOT NULL,
  host TEXT NOT NULL,
  hits INTEGER NOT NULL,
  PRIMARY KEY (day, host)
) WITHOUT ROWID;

CREATE TABLE visitors (
  day    INTEGER PRIMARY KEY,
  people INTEGER NOT NULL
);
