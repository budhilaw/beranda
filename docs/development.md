# Development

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
cargo llvm-cov            # the same, with line coverage (needs cargo-llvm-cov)
cargo clippy --all-targets
cargo fmt
cargo audit               # known advisories in the dependency tree
```

All of these run on every push in `.github/workflows/ci.yml`, along with a
build of the Docker image. The tests cover 96.6% of lines (8 December 2026);
what is left is mostly the call to Cloudflare for Turnstile and error paths
that need a failing disk.

To see the site with something on it, fill a fresh install with sample posts,
projects, photos and comments:

```sh
BERANDA_USER=you BERANDA_PASSWORD=… python3 scripts/seed.py --portrait me.png
```

It signs in and uses the admin's own routes, and downloads its sample photos
from picsum.photos. It stops if the site already has content.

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
src/webauthn.rs    passkey checks: client data, authenticator data, ES256
src/subscribe.rs   the subscribe and unsubscribe pages, and announcing new posts
src/stats.rs       page-view counting and the report behind Admin, Stats
src/jobs.rs        once-a-minute chores: save counts, announce posts
src/media.rs       upload streaming, type sniffing, resizing
src/markdown.rs    Markdown to HTML; src/highlight.rs colours the code blocks
src/notify.rs      the comment webhook
src/site.rs        settings, cached in memory
tests/site.rs      the HTTP flows, run against a throwaway data folder
tests/cli.rs       the binary itself: commands, environment checks, a clean stop
templates/         askama templates (admin/ for the admin)
assets/            CSS, JS, fonts; compiled into the binary
migrations/        SQL, applied in order at startup
```

To change the schema, add the next numbered file under `migrations/` and list
it in `src/db.rs`.
If a change alters the HTML that Markdown produces, bump `VERSION` in
`src/markdown.rs` and every stored post is rendered again at the next start.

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

## Credits

Fonts are Barlow for text and Literata for headings, both under the SIL Open
Font License (`assets/fonts/OFL.txt`, `assets/fonts/OFL-Literata.txt`). The editor's toolbar icons are from Material Icons
(Apache 2.0) and the brand marks from Simple Icons (CC0).
