CREATE TABLE settings (
  key   TEXT PRIMARY KEY,
  value TEXT NOT NULL
) WITHOUT ROWID;

CREATE TABLE admin (
  id            INTEGER PRIMARY KEY CHECK (id = 1),
  username      TEXT NOT NULL,
  password_hash TEXT NOT NULL
);

CREATE TABLE sessions (
  token_hash TEXT PRIMARY KEY,
  expires_at INTEGER NOT NULL
) WITHOUT ROWID;

CREATE TABLE media (
  id            INTEGER PRIMARY KEY,
  kind          TEXT NOT NULL CHECK (kind IN ('image', 'video')),
  file          TEXT NOT NULL UNIQUE,
  thumb         TEXT,
  width         INTEGER,
  height        INTEGER,
  bytes         INTEGER NOT NULL,
  alt           TEXT NOT NULL DEFAULT '',
  original_name TEXT NOT NULL DEFAULT '',
  created_at    INTEGER NOT NULL
);

CREATE TABLE posts (
  id            INTEGER PRIMARY KEY,
  kind          TEXT NOT NULL CHECK (kind IN ('blog', 'work')),
  slug          TEXT NOT NULL,
  title         TEXT NOT NULL,
  summary       TEXT NOT NULL DEFAULT '',
  body_md       TEXT NOT NULL DEFAULT '',
  body_html     TEXT NOT NULL DEFAULT '',
  thumb_id      INTEGER REFERENCES media (id) ON DELETE SET NULL,
  status        TEXT NOT NULL DEFAULT 'draft' CHECK (status IN ('draft', 'published')),
  published_at  INTEGER,
  role          TEXT NOT NULL DEFAULT '',
  client        TEXT NOT NULL DEFAULT '',
  year          TEXT NOT NULL DEFAULT '',
  link          TEXT NOT NULL DEFAULT '',
  comments_open INTEGER NOT NULL DEFAULT 1,
  created_at    INTEGER NOT NULL,
  updated_at    INTEGER NOT NULL,
  UNIQUE (kind, slug)
);
CREATE INDEX posts_listing ON posts (kind, status, published_at DESC);

CREATE TABLE post_media (
  post_id  INTEGER NOT NULL REFERENCES posts (id) ON DELETE CASCADE,
  media_id INTEGER NOT NULL REFERENCES media (id) ON DELETE CASCADE,
  position INTEGER NOT NULL,
  PRIMARY KEY (post_id, media_id)
) WITHOUT ROWID;

CREATE TABLE comments (
  id         INTEGER PRIMARY KEY,
  post_id    INTEGER NOT NULL REFERENCES posts (id) ON DELETE CASCADE,
  author     TEXT NOT NULL,
  email      TEXT NOT NULL DEFAULT '',
  body       TEXT NOT NULL,
  status     TEXT NOT NULL DEFAULT 'pending' CHECK (status IN ('pending', 'approved', 'rejected')),
  ip_hash    TEXT NOT NULL DEFAULT '',
  created_at INTEGER NOT NULL
);
CREATE INDEX comments_by_post ON comments (post_id, status, created_at);
CREATE INDEX comments_by_status ON comments (status, created_at DESC);

CREATE TABLE gallery (
  id         INTEGER PRIMARY KEY,
  media_id   INTEGER NOT NULL UNIQUE REFERENCES media (id) ON DELETE CASCADE,
  caption    TEXT NOT NULL DEFAULT '',
  position   INTEGER NOT NULL,
  created_at INTEGER NOT NULL
);
CREATE INDEX gallery_order ON gallery (position);
