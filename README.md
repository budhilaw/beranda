<p align="center">
  <img src="brand/logo.svg" width="96" height="96" alt="beranda logo">
</p>

<h1 align="center">beranda</h1>

<p align="center">
  A personal website in one Rust binary and one SQLite file.<br>
  Blog, portfolio, photo gallery, moderated comments and an admin to run it.
</p>

<p align="center">
  <a href="https://github.com/budhilaw/beranda/actions/workflows/ci.yml"><img src="https://github.com/budhilaw/beranda/actions/workflows/ci.yml/badge.svg" alt="CI"></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-MIT-17150f" alt="MIT license"></a>
  <img src="https://img.shields.io/badge/rust-1.88%2B-b7410e" alt="Rust 1.88 or newer">
  <img src="https://img.shields.io/badge/memory-2%20MiB-cfebdd" alt="2 MiB of memory">
  <img src="https://img.shields.io/badge/image-16%20MB-cfebdd" alt="16 MB Docker image">
  <img src="https://img.shields.io/badge/MCP-2026--07--28-cfebdd" alt="Model Context Protocol 2026-07-28">
</p>

<p align="center">
  <a href="#quick-start">Quick start</a> ·
  <a href="docs/deploy.md">Deploy</a> ·
  <a href="docs/configuration.md">Configure</a> ·
  <a href="docs/api.md">API and MCP</a> ·
  <a href="docs/security.md">Security</a>
</p>

![The home page of a beranda site with sample content](docs/img/home.png)

| The blog | The editor |
|---|---|
| ![Blog list with search and thumbnails](docs/img/blog.png) | ![Post editor with publish panel and thumbnail](docs/img/editor.png) |

*Beranda* is Indonesian for a front porch: the part of a house a visitor sees
first.

## What you get

- **Writing.** Blog posts and projects in Markdown or a visual editor, with
  drafts, scheduling, tags, search and highlighted code. The editor keeps what
  you type every ten seconds, and each save keeps the version before it, so an
  older one can be compared and put back.
- **Two languages.** A post can have a twin in English or Indonesian. Readers
  get a link between the two, search engines get `hreflang`, and lists show
  the half in the site's own language.
- **Readers.** Related posts under each article, new posts by e-mail for
  people who ask for them, and page-view counts that use no cookie and store
  no address.
- **Photos.** A gallery, plus uploads resized to three sizes with EXIF and GPS
  removed. Files can live on disk or in an S3-compatible bucket.
- **Comments.** Nothing shows until you approve it. A webhook tells you when
  one is waiting.
- **An owner and invited authors.** Argon2id passwords, passkeys, two-step
  sign-in, a device list, an activity log and scheduled backups. Authors write their own
  posts and get a page with their name on it; they can't reach your settings.
- **Found by search and answer engines.** Structured data on every page, a
  sitemap, `/llms.txt`, and a Markdown copy of each post at its address plus
  `.md`.
- **An API for programs.** Scoped, expiring keys and an MCP endpoint, so an
  assistant can draft a post without reaching your password or settings.
- **Small.** The live site holds about 2 MiB of memory. The Docker image is
  16 MB with no shell and no libc. Pages are plain server-rendered HTML.

## Quick start

Docker:

```sh
git clone https://github.com/budhilaw/beranda && cd beranda
docker compose up -d --build
docker compose logs beranda     # prints the one-time setup link
```

Cargo (Rust 1.88 or newer and a C compiler):

```sh
cargo run
```

Nix:

```sh
nix run github:budhilaw/beranda
```

Open the setup link, choose a username and password, and you are in the admin.
To see it with something on it, `scripts/seed.py` fills a fresh site with
sample posts and photos.

## Docs

- [Deploying](docs/deploy.md): Docker, a TLS proxy, buckets and backups
- [Configuration](docs/configuration.md): environment variables, e-mail, authors, analytics, notifications
- [API keys and MCP](docs/api.md): permissions, tools and limits
- [How it protects itself](docs/security.md)
- [Development](docs/development.md): tests, layout, measurements and credits

## Not included

- HEIC photos and `.mov` video. Convert to JPEG and MP4 first.
- Thumbnails cut from video. A video shows the poster image you pick for it.
- Comment notifications by e-mail. They go to a webhook.
- Languages other than English and Indonesian for a post's twin, and a
  translated interface. Menus and buttons are in English.
- Passkeys with an algorithm other than ES256. Every current phone, laptop
  and security key offers it.
- Roles beyond owner and author. There is no editor who reviews other
  people's posts.
- Code highlighting beyond about a dozen languages. Others are shown plain.

## License

MIT, see [LICENSE](LICENSE).
