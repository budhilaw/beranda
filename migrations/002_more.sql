ALTER TABLE media ADD COLUMN mid TEXT;
ALTER TABLE media ADD COLUMN poster_id INTEGER REFERENCES media (id) ON DELETE SET NULL;

ALTER TABLE sessions ADD COLUMN created_at INTEGER NOT NULL DEFAULT 0;
ALTER TABLE sessions ADD COLUMN device TEXT NOT NULL DEFAULT '';
ALTER TABLE sessions ADD COLUMN ip TEXT NOT NULL DEFAULT '';

ALTER TABLE admin ADD COLUMN totp_secret TEXT;
ALTER TABLE admin ADD COLUMN totp_on INTEGER NOT NULL DEFAULT 0;
ALTER TABLE admin ADD COLUMN totp_step INTEGER NOT NULL DEFAULT 0;

CREATE TABLE recovery_codes (
  code_hash TEXT PRIMARY KEY
) WITHOUT ROWID;

CREATE TABLE post_tags (
  post_id INTEGER NOT NULL REFERENCES posts (id) ON DELETE CASCADE,
  slug    TEXT NOT NULL,
  name    TEXT NOT NULL,
  PRIMARY KEY (post_id, slug)
) WITHOUT ROWID;
CREATE INDEX post_tags_by_slug ON post_tags (slug);

CREATE VIRTUAL TABLE posts_fts USING fts5 (
  title, summary, body_md,
  content = 'posts', content_rowid = 'id',
  tokenize = 'unicode61 remove_diacritics 2'
);
CREATE TRIGGER posts_fts_insert AFTER INSERT ON posts BEGIN
  INSERT INTO posts_fts (rowid, title, summary, body_md) VALUES (new.id, new.title, new.summary, new.body_md);
END;
CREATE TRIGGER posts_fts_delete AFTER DELETE ON posts BEGIN
  INSERT INTO posts_fts (posts_fts, rowid, title, summary, body_md) VALUES ('delete', old.id, old.title, old.summary, old.body_md);
END;
CREATE TRIGGER posts_fts_update AFTER UPDATE OF title, summary, body_md ON posts BEGIN
  INSERT INTO posts_fts (posts_fts, rowid, title, summary, body_md) VALUES ('delete', old.id, old.title, old.summary, old.body_md);
  INSERT INTO posts_fts (rowid, title, summary, body_md) VALUES (new.id, new.title, new.summary, new.body_md);
END;
INSERT INTO posts_fts (posts_fts) VALUES ('rebuild');
