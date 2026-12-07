# Configuration

## Environment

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
| `BERANDA_S3_ENDPOINT` | empty | S3-compatible storage, like `https://ACCOUNT_ID.r2.cloudflarestorage.com` for Cloudflare R2. See [Deploying](deploy.md). |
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
