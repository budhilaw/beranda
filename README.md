# beranda

A personal website in one Rust binary: blog, portfolio, photo gallery, comments
with moderation, and an admin to run it all. Data lives in a single SQLite file.

- Blog and work posts take a Markdown body, a thumbnail, tags, attached photos
  and video, and can be drafts or scheduled. Code blocks are highlighted. The
  editor shows the post as it will look while you type, and has a Markdown
  switch for tables, embeds and raw HTML.
- Readers can comment; nothing shows until you approve it. A webhook can tell
  you when one is waiting.
- The gallery holds photos you upload, caption and reorder.
- Photos are resized to three sizes and stripped of EXIF (GPS included). Video
  is stored as uploaded, served with range requests, and can take a poster image.
- Search covers every published post and project.

Pages are rendered on the server with compile-time templates (askama). The
browser gets plain HTML, one stylesheet and a small script for the photo viewer
and the theme switch. CSS, JS and fonts are compiled into the binary.

## Run it locally

It needs Rust 1.88 or newer and a C compiler, which builds the bundled SQLite
and WebP encoder.

```sh
cargo run
```

With Nix, the flake brings the toolchain, and can build or start the site on
its own:

```sh
nix develop     # cargo, clippy, rustfmt and cargo-audit; direnv loads it from .envrc
nix run         # build and start
```

On first start it prints a setup link:

```
No owner account yet. Create it at:
  http://localhost:8080/admin/setup?token=…
```

Open it, choose a username and password, and you land in the admin. The link
works once; after that, sign in at `/admin`.

```sh
cargo test                # unit tests and the HTTP flows in tests/
cargo clippy --all-targets
cargo fmt
cargo audit               # known advisories in the dependency tree
```

The same four run on every push in `.github/workflows/ci.yml`, along with a
build of the Docker image.

To see the site with something on it, fill a fresh install with sample posts,
projects, photos and comments:

```sh
BERANDA_USER=you BERANDA_PASSWORD=… python3 scripts/seed.py --portrait me.png
```

It signs in and uses the admin's own routes, and downloads its sample photos
from picsum.photos. It stops if the site already has content.

## Run it in Docker

```sh
docker compose up -d --build
docker compose logs beranda     # the setup link is here
```

The image is `FROM scratch` with a static musl binary: no shell, no libc, about
16 MB. The container runs as a non-root user with a read-only filesystem and no
capabilities; `/data` is the only writable path. `beranda healthcheck` is built
into the binary, so the health check needs nothing else in the image. The build
stage is pinned to an image digest; the Dockerfile says how to move it forward.

If you bind-mount a host folder instead of the named volume, give it to the
container's user first: `chown 65532:65532 ./data`.

## Settings

All optional, read from the environment.

| Variable | Default | What it does |
|---|---|---|
| `BERANDA_ADDR` | `127.0.0.1:8080` | Address to listen on. The image sets `0.0.0.0:8080`. |
| `BERANDA_DATA` | `data` | Folder for `beranda.db` and `media/`. |
| `BERANDA_BASE_URL` | `http://localhost:8080` | Public address. With `https://`, cookies get `Secure` and responses get HSTS. |
| `BERANDA_TRUST_PROXY` | `0` | `1` reads the visitor's address from `CF-Connecting-IP` or `X-Forwarded-For`. Only behind your own proxy. |
| `BERANDA_MAX_UPLOAD_MB` | `200` | Largest single upload. Photos are capped at 30 MB regardless. |
| `BERANDA_NOTIFY_URL` | empty | Where to POST when a comment is waiting. See below. |
| `BERANDA_SMTP_URL` | empty | Mail server for alert e-mails, like `smtps://user:password@smtp.example.com:465`. See below. |
| `BERANDA_MAIL_FROM` | empty | The sender, like `Beranda <alerts@example.com>`. Needed with `BERANDA_SMTP_URL`. |
| `BERANDA_MAIL_TO` | the e-mail in Settings | Where alerts go. |
| `BERANDA_TURNSTILE_SITE_KEY` | empty | Cloudflare Turnstile site key. With both keys set, sign-in and comments need the check. |
| `BERANDA_TURNSTILE_SECRET` | empty | Cloudflare Turnstile secret key. |
| `BERANDA_S3_ENDPOINT` | empty | S3-compatible storage, like `https://ACCOUNT_ID.r2.cloudflarestorage.com` for Cloudflare R2. See below. |
| `BERANDA_S3_ACCESS_KEY` | empty | Access key ID for that storage. |
| `BERANDA_S3_SECRET_KEY` | empty | Its secret access key. |
| `BERANDA_MEDIA_BUCKET` | empty | Public bucket for photos. Without it, photos stay on the server's disk. |
| `BERANDA_MEDIA_URL` | empty | The address that bucket is served from, like `https://media.example.com`. Needed with the bucket. |
| `BERANDA_BACKUP_BUCKET` | empty | Private bucket for database backups. Turns on the schedule under Settings, Backup. |
| `BERANDA_VIDEO_UPLOADS` | `0` | `1` lets MP4 and WebM files be uploaded. Off, video is a YouTube link on its own line in a post. |

Everything else (name, headline, portrait, site icon, image for shared links,
links, time zone, comments on or off) is in the admin under Settings.

## Comment notifications

Set `BERANDA_NOTIFY_URL` and beranda sends a JSON POST there when a comment
arrives, at most once a minute:

```json
{ "text": "New comment from Rina on “Post title” is waiting: https://example.com/admin/comments",
  "content": "…the same sentence…" }
```

Slack incoming webhooks read `text` and Discord webhooks read `content`, so both
take it as it is. This was tested against a local listener, not against either
service. The address is set only in the environment, never from the admin, so a
visitor or a stolen session can't point the server somewhere else.

## Sign-in alerts and the human check

Signing in is two steps: username or e-mail and password first, then the
authenticator code on its own page when two-step sign-in is on. Five wrong tries
from one address block it for 15 minutes.

With `BERANDA_SMTP_URL` and `BERANDA_MAIL_FROM` set, beranda e-mails you after
every sign-in and when an address gets blocked (at most one block e-mail every
five minutes). `smtps://` is TLS from the first byte, usually port 465;
`smtp://host:587?tls=required` is STARTTLS. Settings, Security has a button
that sends a test.

With the two Turnstile keys set, the sign-in form and the comment form both
carry Cloudflare's check and refuse a post without it. That is the one outside
script on the site, and the content policy only allows it while the keys are
set. Visitors without JavaScript can't comment then. Create the keys under
Turnstile in the Cloudflare dashboard, for your domain.

## API keys and MCP

A program can work on the site through `POST /mcp`, which speaks the Model
Context Protocol over HTTP: the stateless 2026-07-28 revision and the older
`initialize` handshake. It needs a key, sent as `Authorization: Bearer brd_...`.

Create keys under Settings, API keys. Creating one asks for your password
again, and a fresh authenticator code when two-step sign-in is on. The key is
shown once and stored only as a SHA-256 hash. Each key has a name, an expiry
of one day to one year, and the permissions you tick:

| Permission | Tools |
| --- | --- |
| Read | `list_posts`, `get_post`, `list_media` |
| Write drafts | `save_draft` (published posts are refused) |
| Upload photos | `upload_media` (base64, up to 8 MB), `set_media_alt` |
| Publish | `publish_post`, `unpublish_post`, `add_to_gallery`, editing live posts |
| Moderate comments | `list_comments`, `moderate_comment` |

A key only sees the tools its permissions cover. No tool reaches the password,
two-step sign-in, devices, keys, settings or backups, and none deletes posts
or media. Text sent through a key must be Markdown: raw HTML and `javascript:`
links are refused.

To connect Claude Code:

```sh
claude mcp add --transport http beranda https://your-domain/mcp \
  --header "Authorization: Bearer brd_..."
```

Ten wrong keys from one address block it for 15 minutes, a key may make 120
requests a minute, and at most ten keys work at a time. Changing the password
revokes every key. Everything a key does is listed under Settings, Activity
with the key's name.

## Photos and backups in a bucket

Set the three `BERANDA_S3_*` values and beranda can keep its files in
S3-compatible storage. It is written for Cloudflare R2: create an API token
under R2 with Object Read & Write, limited to the buckets below.

With `BERANDA_MEDIA_BUCKET` and `BERANDA_MEDIA_URL`, an uploaded photo is
checked and resized on the server as before, then stored in the bucket and
removed from the disk. Pages keep their `/media/…` addresses and each one
answers with a permanent redirect to the bucket, so nothing in your posts
changes. Make that bucket public through a custom domain in the R2 dashboard and
use that domain as `BERANDA_MEDIA_URL`. To move photos that are already on the
disk, stop the site and run `beranda migrate-media` once; it can be run again if
it is interrupted.

With `BERANDA_BACKUP_BUCKET`, the database is copied to that bucket on the
schedule set under Settings, Backup: how often, and how many days each copy is
kept. Old copies go only after a new one is up, and the newest three always
stay. Keep this bucket private. A photo deleted in the admin moves to
`deleted/` in the backup bucket and is removed for good after 30 days; without a
backup bucket it is deleted at once. If a scheduled backup fails it is tried
again every hour, and you get one e-mail when alert e-mails are set up.

Photos in the bucket are the only copy. The database backup does not contain
them.

## Putting it online

beranda speaks plain HTTP. Put a proxy that handles TLS in front of it. With
Caddy that is the whole config:

```
example.com {
    reverse_proxy 127.0.0.1:8080
}
```

Then set `BERANDA_BASE_URL=https://example.com` and `BERANDA_TRUST_PROXY=1`.

## Backups

```sh
beranda backup /path/to/backups --keep 14
```

Each run writes a new folder, `beranda-20261202-071822`, holding `beranda.db`
and a copy of `media/`. SQLite makes the database copy itself, so it is
consistent even while the site is serving. `--keep 14` removes all but the 14
newest folders; leave it off to keep everything. To restore, stop the site and
put the two back in the data folder.

Settings, Backup downloads the same thing as one `.tar` file after asking for
your password. It is the quick way to take a copy by hand; cron is still the
way to have one every night.

In Docker, uncomment the `./backups:/backups` volume in `compose.yaml`, then run
it from the host's cron:

```
15 3 * * *  docker compose -f /srv/beranda/compose.yaml exec -T beranda /beranda backup /backups --keep 14
```

A backup on the same disk doesn't survive that disk. Copy the folder somewhere
else as well.

## Measured

The first two rows are from a live deployment on 7 December 2026, serving 14
posts and projects with 23 photos in a bucket. The rest are from an M4 MacBook
Air, 2 December 2026.

| | |
|---|---|
| Container memory, serving the live site | 2.0 MiB |
| Docker image (linux/amd64) | 16 MB on disk, 5.3 MB to pull |
| Release binary (macOS arm64) | 7.1 MB |
| Lighthouse, phone: home / post / gallery / search | 97 / 100 / 98 / 100 performance; 100 accessibility, best practices and SEO on all four |
| Lighthouse, desktop, same pages | 100 across the board |

Lighthouse ran against the local server with its default throttling, on test
content. One 3000 px image came out as a 312 KB JPEG at full size, a 37 KB WebP
at 1200 px and a 17 KB WebP at 640 px; the same pixels as JPEG were 123 KB and
52 KB.

Resizing a photo is the one moment it needs real memory: roughly four bytes per
pixel of the upload, one photo at a time. The compose file allows 256 MB for that.

## How it protects itself

- One owner account. The password is hashed with Argon2id; sessions are random
  tokens stored only as SHA-256 hashes, in an `HttpOnly`, `SameSite=Lax` cookie.
- Two-step sign-in with any authenticator app (TOTP), off until you turn it on
  under Settings. A code works once. Eight recovery codes cover a lost phone.
- Settings lists every signed-in device and can sign any of them out.
- Sign-in allows five wrong attempts per address every 15 minutes, counts wrong
  two-step codes the same way, and can e-mail you when an address is blocked
  and after every sign-in.
- Optional Cloudflare Turnstile on sign-in and comments.
- API keys are checked before the request body is read, never accepted from
  a cookie or the address, limited to the permissions ticked, and always expire.
- Every request that changes something must come from the site's own origin.
- A strict Content-Security-Policy: no inline scripts or styles, nothing loaded
  from other hosts except images and video you link to.
- Uploads are identified by their first bytes, not their name. Photos are
  re-encoded, so the original file never reaches visitors.
- Comments are plain text, escaped on output. A hidden field, a signed timestamp
  and a per-address limit keep most scripts out, and nothing is public until
  approved.
- Drafts and future-dated posts return 404 to everyone but the signed-in owner,
  and stay out of search, tag pages and the feed.
- A client gets 10 seconds to send its headers and may stall for at most 30
  seconds mid-upload. At most 512 connections are open at once.
- Failed and successful sign-ins, lockouts, refused cross-origin requests and
  password changes each write one line to stderr, starting with a timestamp and
  `security event=`. `docker compose logs beranda | grep security` shows them.

## Layout

```
src/main.rs        the binary: listen, graceful shutdown, healthcheck and backup commands
src/lib.rs         builds the router; tests start the site through it
src/public.rs      the site visitors see: pages, search, tags, feed, sitemap
src/admin/         one file per area: session, posts, media, gallery, comments, settings
src/models/        queries, one file per table family
src/auth.rs        sessions, origin check, rate limiter
src/apikey.rs      API keys: creation, checking, limits
src/mcp.rs         the /mcp endpoint and its tools
src/totp.rs        one-time codes for two-step sign-in
src/media.rs       upload streaming, type sniffing, resizing
src/markdown.rs    Markdown to HTML; src/highlight.rs colours the code blocks
src/notify.rs      the comment webhook
src/site.rs        settings, cached in memory
tests/site.rs      the HTTP flows, run against a throwaway data folder
templates/         askama templates (admin/ for the admin)
assets/            CSS, JS, fonts; compiled into the binary
migrations/        SQL, applied in order at startup
```

To change the schema, add the next numbered file under `migrations/` and list
it in `src/db.rs`.
If a change alters the HTML that Markdown produces, bump `VERSION` in
`src/markdown.rs` and every stored post is rendered again at the next start.

## Not included

- HEIC photos and `.mov` video. Convert to JPEG and MP4 first.
- Thumbnails cut from video. A video shows the poster image you pick for it.
- Comment notifications by e-mail. They go to a webhook.
- More than one author.
- Languages beyond the dozen or so the code highlighter knows (Rust, Go,
  JavaScript and TypeScript, Python, shell, SQL, Nix, TOML, YAML, JSON and the
  C family). Anything else is shown plain.

## License

MIT, see `LICENSE`.

Fonts are Barlow for text and Literata for headings, both under the SIL Open
Font License (`assets/fonts/OFL.txt`, `assets/fonts/OFL-Literata.txt`). The editor's toolbar icons are from Material Icons
(Apache 2.0) and the brand marks from Simple Icons (CC0).
