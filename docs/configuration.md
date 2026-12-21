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
| `BERANDA_OPS_TOKEN` | empty | At least 32 characters. Opens the status report to whoever sends it. See below. |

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

With a mail server set, beranda e-mails you after every sign-in and when an
address gets blocked (at most one block e-mail every five minutes).

With the two Turnstile keys set, the sign-in form and the comment form both
carry Cloudflare's check and refuse a post without it. That is the one outside
script on the site, and the content policy only allows it while the keys are
set. Visitors without JavaScript can't comment then. Create the keys under
Turnstile in the Cloudflare dashboard, for your domain.

## E-mail

The mail server sends sign-in alerts, password reset links and author
invitations. Set it in one of two places:

- **Settings, E-mail.** Server, port, TLS or STARTTLS, username, password and
  the From address. The password is stored in the site's database, so it is
  also in every backup. The page never shows it again; leave the box empty to
  keep the saved one. There is no unencrypted option.
- **The environment.** `BERANDA_SMTP_URL` and `BERANDA_MAIL_FROM`. `smtps://`
  is TLS from the first byte, usually port 465; `smtp://host:587?tls=required`
  is STARTTLS. When these are set they win, and the form in Settings is
  replaced by a note saying so.

Alerts go to the address under Settings, Links, or to `BERANDA_MAIL_TO` when
that is set. Settings, E-mail has a button that sends a test and shows what
the server answered if it fails.

## Authors

Settings, Authors adds people who write on the site. Each one gets a link that
works for seven days and chooses their own password with it. If a mail server
and their address are set, the link is e-mailed; it is also shown once on the
page so you can send it yourself.

An author can write, publish, schedule and delete their own blog posts, upload
media, and change their own profile, password, two-step sign-in and devices.
Everything else returns 403 for them: Work, the gallery, comments, site
settings, backups, API keys and other authors.

Each author who has signed in has a page at `/author/<name>` with their photo,
bio and posts. Once the site has more than one account, posts carry a byline
that links there. A comment sent from an author's e-mail address shows their
name as a link to that page with an "Author" tag, and the moderation queue
warns you about it first, because anyone can type an address into the form.

Removing an author signs them out and moves their posts to the owner.

## A forgotten password

With a mail server set, the sign-in page links to "Forgot your password?". It
e-mails a link that works once, for an hour, to the address on the account's
profile. The page answers the same way whether or not the account exists, and
takes three requests per address every 15 minutes.

Without a mail server, or without an address on the profile, make the link on
the server:

```sh
docker compose exec beranda /beranda reset-password <username>
```

A new password signs every device out. For the owner it also revokes every API
key. Two-step sign-in stays on, so a stolen inbox alone doesn't open the
account.

## Scheduling a post

Pick a date in the future under "Publish date" and the button reads
"Schedule". The post stays out of the site, the feed, the sitemap and search
until that time, then appears with no further step. The admin's overview lists
what is waiting.

## Search and answer engines

Nothing to switch on. Every page has a canonical address, Open Graph tags and
JSON-LD (`WebSite`, `BlogPosting`, `CreativeWork`, `ProfilePage`,
`BreadcrumbList`). `/sitemap.xml` lists posts, tags and author pages,
`/feed.xml` is the RSS feed, and `/robots.txt` keeps crawlers out of the admin
and search results.

For language models, `/llms.txt` is an index of the site in Markdown,
`/llms-full.txt` holds every post in one file, and each post is also served as
Markdown at its own address plus `.md`, like `/blog/hello.md`.

Fill in the description under Settings, Site and the links under Settings,
Links: both end up in the structured data.

## The status report

For your own monitoring. Set `BERANDA_OPS_TOKEN` to a long random string and
these addresses answer a request that carries it as `Authorization: Bearer …`:

- `/ops/status` checks the database, both storage buckets and the last backup,
  and says whether mail and the human check are set up.
- `/ops/comments` gives the number of comments waiting and the five newest,
  without e-mail addresses.

Both only read. One more address changes something: a `POST` to `/ops/backup`
starts a backup to the bucket, the same as the button under Settings, and a
`GET` there says whether it is still going and how the last one went. It
refuses to start another within five minutes of a good one.

Without the token, or with a wrong one, all of them answer 404 like any
address that doesn't exist.

## Google Analytics

Paste a measurement ID (`G-…`) or a Google tag ID (`GTM-…`) under Settings,
Site. Public pages then load Google's tag, and the content policy on those
pages allows it. The admin never loads it. Visitors whose browser sends Do Not Track or Global Privacy Control
are skipped. An empty field turns it off and the stricter policy returns.

## The footer line

Settings, Site has the line shown at the bottom of every page. `{year}` and
`{name}` are filled in, and `[text](https://…)` makes a link. Anything else is
shown as typed, HTML included. Left empty, it reads
"© 2026 Your Name. Built with Beranda." with a link to this project.

## Posts in two languages

The editor's Language panel says which language a post is in. "Write the
Indonesian version" (or English, whichever is missing) copies it into a draft in the other language and links the two;
an existing post can be linked from the same panel. Once both halves are
published, each page links to the other, both carry `hreflang`, and the
sitemap lists them as alternates. Lists, the feed and related posts show the
half written in the site's language, set under Settings, Site.

## Older versions and kept changes

Saving a post whose title, summary or body changed keeps the version it
replaced, up to 50 per post. "Compare or restore a version" in the editor
shows what differs line by line. Restoring keeps the text it replaces as a
version too, so it can be undone.

While you type, the editor stores a copy every ten seconds without touching
the post. If the tab closes before you save, the editor offers that copy the
next time you open the post. Saving or discarding removes it. Each account has
its own.

## Passkeys

Settings, Security has a Passkeys section. Adding one asks for the password
again, and for a code when two-step sign-in is on. After that, "Sign in with a
passkey" on the sign-in page is enough: the device checks a fingerprint, face
or PIN, so no password or code is asked for. An account holds up to ten.

Passkeys are tied to the host in `BERANDA_BASE_URL`. If the site moves to
another domain, sign in with the password and add them again.

## New posts by e-mail

Needs a mail server (see E-mail above). Turn it on under Settings,
Subscribers. A form then shows under each blog post, at the foot of the blog
page and at `/subscribe`.

- An address is added only after its owner opens the link in a confirmation
  message. Addresses that never confirm are deleted after a week.
- A blog post is announced once, ten minutes after it goes live, so a quick
  unpublish to fix a typo sends nothing. A translated pair gets one message
  with both links. Projects and posts published before the first subscriber
  are not announced.
- Every message has an unsubscribe link, and mail programs that show their own
  unsubscribe button can use it directly. Unsubscribing deletes the address.
- The owner can see and remove addresses in Settings. Authors and API keys
  can't.

## Stats

Admin, Stats shows page views and visitors per day, the most read pages and
the sites that sent readers, for 7, 30 or 90 days. Counting happens on the
server as a page is served, so there is no script and no cookie.

- Left out: signed-in accounts, programs that name themselves as bots,
  prefetches, feeds and pages that weren't found.
- A visitor is told apart by a hash of their address, browser name and a
  random value that changes every day and exists only in memory. The hash is
  never written to disk. What the database keeps is totals per day.
- Counts are kept for 400 days. Untick "Count page views" under Settings,
  Site to stop.
