#!/usr/bin/env python3
"""Fills a running beranda with sample posts, projects, photos and comments.

Everything goes through the admin's own routes, so photos get resized the same
way a real upload does. Sample photos come from picsum.photos and are cached in
--cache between runs.

    BERANDA_USER=you BERANDA_PASSWORD=... python3 scripts/seed.py
    BERANDA_SESSION=<cookie value> python3 scripts/seed.py --portrait me.png

With an API key it goes through /mcp instead, which needs no sign-in. A key
can't change settings or write comments, so those two parts are left out. The
key needs Read, Write drafts, Upload photos and Publish.

    BERANDA_API_KEY=brd_... python3 scripts/seed.py --base https://your-domain
"""

import argparse
import base64
import html
import json
import os
import re
import sys
import time
import urllib.error
import urllib.parse
import urllib.request
import uuid
from http.cookiejar import CookieJar
from pathlib import Path

LANDSCAPE = (2000, 1333)
PORTRAIT = (1333, 2000)
SQUARE = (1600, 1600)

# name: (picsum id, size, alt text)
PHOTOS = {
    "desk": (0, LANDSCAPE, "A laptop, a phone and a cup of coffee on a wooden table"),
    "clock": (175, LANDSCAPE, "A black and white wall clock showing five past seven"),
    "parts": (36, LANDSCAPE, "Small electronics and tools laid out in rows on a white board"),
    "setup": (60, LANDSCAPE, "A monitor, keyboard, tablet and notebooks arranged on a dark desk"),
    "mac": (119, LANDSCAPE, "A closed silver laptop beside a book on a white desk"),
    "plans": (20, LANDSCAPE, "Notebooks, a phone and a laptop on a desk seen from above"),
    "street": (57, LANDSCAPE, "An empty city street between tall brick buildings"),
    "phone": (160, LANDSCAPE, "A phone lying on a table, out of focus"),
    "kitchen": (48, LANDSCAPE, "A laptop on a wooden counter in a bright kitchen"),
    "watch": (4, LANDSCAPE, "Hands writing in a notebook next to a laptop, a watch on the wrist"),
    "kit": (26, LANDSCAPE, "A wallet, headphones, a phone and a camera lens laid out on grey felt"),
    "cars": (133, LANDSCAPE, "Two old cars parked in front of yellow garage doors"),
    "canal": (164, PORTRAIT, "Houses along a canal with small boats tied up"),
    "hill": (49, SQUARE, "White houses and windmills on a hillside under a pale sky"),
    "boat": (124, LANDSCAPE, "A small red boat alone on dark green water"),
    "rails": (155, PORTRAIT, "Railway tracks running along the coast"),
    "peaks": (29, LANDSCAPE, "Snow on a mountain range under a blue sky"),
    "hiker": (177, SQUARE, "A hiker standing on a ridge, looking down a valley"),
    "roofs": (188, LANDSCAPE, "Snow-covered rooftops of a town seen from above"),
    "light": (58, PORTRAIT, "A lighthouse on a rocky shore, in black and white"),
    "shed": (76, LANDSCAPE, "A bicycle leaning against a weathered wooden shed"),
    "bloom": (152, SQUARE, "Purple flowers in close-up"),
    "cafe": (192, LANDSCAPE, "People at cafe tables, dark against a wall of windows"),
}

GALLERY = [
    ("cars", "Garage doors, the only yellow thing on the street"),
    ("canal", "Low tide in the canal"),
    ("hill", "Windmills that stopped turning long ago"),
    ("boat", "One boat, no hurry"),
    ("rails", "The slow train runs along the water"),
    ("peaks", "First clear morning after three days of cloud"),
    ("hiker", "Halfway. The valley is the way back."),
    ("roofs", "Snow overnight"),
    ("light", "Shot on a roll of black and white I forgot I had"),
    ("shed", "Someone's bike has stood here all week"),
    ("bloom", "From the neighbour's fence"),
    ("cafe", "Waiting out the rain"),
]

BLOG = [
    {
        "title": "One binary, one file, one small bill",
        "summary": "This site is a single Rust program and a single SQLite file. Idle in Docker, it holds about 2 MiB of memory.",
        "thumb": "desk",
        "when": "2026-11-28T09:10",
        "tags": "rust, sqlite, self-hosting",
        "body": """I rebuilt this site as one program. No separate database server, no Node process, no queue. It reads one SQLite file and serves HTML.

## What it costs to run

Serving this site from Docker, the container holds about 2 MiB of memory. The image is 16 MB because it starts `FROM scratch`: there is no shell or libc in it, only the binary.

## How small it is to start

```rust
let (router, setup_token) = beranda::build(cfg).await?;
if let Some(token) = setup_token {
    println!("No owner account yet. Create it at:");
    println!("  {base}/admin/setup?token={token}");
}
```

The first run prints a link that works once. That is the whole install.

![{desk_alt}]({desk})

## What I gave up

One author, one machine. If the site ever needs two servers, SQLite is the first thing I would have to replace. I don't expect to get there with a personal site, and a backup is two things to copy: the database file and a folder of photos.

```sh
beranda backup /backups --keep 14
```
""",
    },
    {
        "title": "Ten seconds to send your headers",
        "summary": "A server that waits forever for a slow client can be held open by a laptop. The fix was a timer the framework doesn't set for you.",
        "thumb": "clock",
        "when": "2026-11-19T20:30",
        "tags": "rust, security",
        "body": """A client can open a connection and then send its request one byte a minute. Each of those connections costs the server a socket and a task. A few thousand of them and nobody else gets in.

`axum::serve` is convenient, but it doesn't set a header timeout, so I wrote the accept loop by hand:

```rust
let mut http = http1::Builder::new();
http.timer(TokioTimer::new());
http.header_read_timeout(Duration::from_secs(10));
```

Three limits now apply to every visitor:

- 10 seconds to finish sending headers
- 30 seconds of silence allowed in the middle of an upload
- 512 connections open at once

## Checking it

I held a socket open with `nc` and typed half a request line. The server closed it at ten seconds. Before the change the socket stayed open until I gave up.
""",
    },
    {
        "title": "Finder is a harder client than any browser",
        "summary": "Notes from building a Mac app that shows a cloud server's files as ordinary folders. Finder asks for everything, all the time, in parallel.",
        "thumb": "mac",
        "when": "2026-11-06T08:00",
        "tags": "macos, swift, rust",
        "body": """Prau puts files from your own server into Finder. The system decides when to list a folder, when to download and when to throw a file away to save disk space. My code only answers its questions.

## Things Finder taught me

1. It lists the same folder several times in a row. Cache the answer or the server gets hammered.
2. It expects every item to keep the same identifier for life. Rename a file on the server and the identifier must not change.
3. It will cancel a download halfway and ask again a second later.

```swift
func enumerateItems(for observer: NSFileProviderEnumerationObserver,
                    startingAt page: NSFileProviderPage) {
    let items = cache.children(of: container)
    observer.didEnumerate(items)
    observer.finishEnumerating(upTo: nil)
}
```

The network half is written in Rust and shared across the four kinds of server the app speaks to. Swift owns everything the user can see.
""",
    },
    {
        "title": "The route that ate my hotspot",
        "summary": "My Mac joined the phone's hotspot and nothing loaded. The VPN had claimed a block of addresses that happened to include the phone.",
        "thumb": "street",
        "when": "2026-10-21T19:45",
        "tags": "networking, macos",
        "body": """On home Wi-Fi everything worked. On the phone's hotspot the Mac connected, got an address, and then nothing loaded at all.

An iPhone hotspot hands out addresses in `172.20.10.0/28`. My VPN client had a route for `172.16.0.0/12`, which covers every address from 172.16 to 172.31. The phone sat inside that range, so traffic meant for the hotspot's own gateway went into the tunnel and vanished.

```sh
netstat -rn -f inet | grep 172.
route -n get 172.20.10.1
```

The second command printed the tunnel interface where it should have printed `en0`. Deselecting that one route on the Mac fixed it within a second.

## What I'd check first next time

When one network works and another doesn't, print the routing table before touching DNS. I lost an evening to DNS.
""",
    },
    {
        "title": "Reading a smartwatch's Bluetooth chatter",
        "summary": "Before writing any code for the watch, I spent a week only listening to what it says to the phone.",
        "thumb": "parts",
        "when": "2026-10-02T07:20",
        "tags": "bluetooth, reverse-engineering, swift",
        "body": """I wanted my watch to talk to an app of my own. The maker doesn't publish how the two speak, so the first week was listening only.

## The setup

A phone with Bluetooth logging turned on, the official app, and a notebook. I did one thing at a time on the watch, such as raising the volume, and wrote down the minute. Then I matched the minute against the log.

## What repeats

Every message starts with the same byte, then a length, then two bytes that name the service and the command. Once that shape was clear, the log stopped being noise.

```
5a 00 0b 00  01 01  01 00 02 00 03 00 04 00  f1 3b
^  length    ^ service/command              ^ checksum
```

The handshake is the hard part. It took longer than everything else put together, and I'll write that up separately.

![{parts_alt}]({parts})
""",
    },
    {
        "title": "Three sizes of every photo",
        "summary": "One 3000 px photo becomes a 312 KB original, a 37 KB medium and a 17 KB small. The page picks whichever fits the screen.",
        "thumb": "plans",
        "when": "2026-09-14T10:00",
        "tags": "images, performance, rust",
        "body": """A phone shouldn't download the same file a 27 inch monitor gets. Every photo uploaded here is saved three times.

| Size | Format | Weight |
|---|---|---|
| 2000 px | JPEG | 312 KB |
| 1200 px | WebP | 37 KB |
| 640 px | WebP | 17 KB |

The same 1200 px picture as JPEG weighed 123 KB, so WebP saves about two thirds there.

```html
<img src="/media/a1b2-s.webp"
     srcset="/media/a1b2-s.webp 640w, /media/a1b2-m.webp 1200w, /media/a1b2.jpg 2000w"
     sizes="(max-width: 720px) 100vw, 720px" alt="…">
```

Location data is stripped on the way in. A photo taken at home shouldn't tell the internet where home is.
""",
    },
    {
        "title": "What stays on the desk",
        "summary": "A short list of the things I use every working day, and the longer list of things I bought and gave away.",
        "thumb": "setup",
        "when": "2026-08-23T16:15",
        "tags": "tools",
        "body": """I clear the desk every Friday. Whatever I put back on Monday without thinking is what I use.

## Stays

- One laptop, closed, plugged into one screen
- A keyboard I've had for six years
- A paper notebook for whatever I'm stuck on
- A USB serial cable, because something on the shelf always needs one

## Went

- The second monitor. I turned my head more and read less.
- A standing desk controller with four memory buttons. I used two heights.
- Every cable organiser I've bought.

![{kit_alt}]({kit})

The notebook earns its place more than anything with a battery. Writing the problem down by hand is slow enough that I often see the answer before I finish the sentence.
""",
    },
    {
        "title": "Booting a newer kernel on an old TV box",
        "summary": "Not finished. Notes so far on getting a set-top box to start a kernel its maker never shipped.",
        "thumb": "",
        "when": "",
        "action": "save",
        "tags": "linux, hardware",
        "body": "Still writing this one. The box boots, the picture is unconfirmed because I don't own a TV.\n",
    },
    {
        "title": "A year of running my own file server",
        "summary": "What broke, what it cost, and whether I'd do it again.",
        "thumb": "kitchen",
        "when": "2026-12-20T09:00",
        "tags": "self-hosting",
        "body": "Scheduled for later this month.\n",
    },
]

WORK = [
    {
        "title": "Prau",
        "summary": "A Mac app that makes files on your own cloud server show up in Finder like any other folder.",
        "thumb": "mac",
        "attach": ["plans", "setup"],
        "when": "2026-11-01T09:00",
        "year": "2026",
        "role": "Design and build",
        "client": "Own project",
        "link": "https://example.com",
        "tags": "macos, swift, rust",
        "body": """Prau connects to Seafile, Nextcloud, ownCloud or any WebDAV server and shows the files in Finder. Files download when you open them and can be removed from the Mac again without deleting them on the server.

## How it's built

The window and the Finder integration are SwiftUI and File Provider. Everything that talks to a server is Rust, shared between the four server types.

## What was hard

Finder asks the same question many times and expects the same answer each time. Most of the work went into a local index that can answer without going to the network.
""",
    },
    {
        "title": "Pillion",
        "summary": "An iPhone app that mirrors a scooter's dashboard on the rider's phone.",
        "thumb": "phone",
        "attach": [],
        "when": "2026-10-12T09:00",
        "year": "2026",
        "role": "iPhone app",
        "client": "Own project",
        "link": "",
        "tags": "swift, bluetooth",
        "body": """Pillion reads speed, fuel and trip data from the scooter over Bluetooth and shows them large enough to read at a glance on a handlebar mount.

It is written in Swift with no third-party code. The screen stays on while riding and dims itself at night.
""",
    },
    {
        "title": "Beranda",
        "summary": "The program behind this website: blog, projects, gallery and comments in one Rust binary.",
        "thumb": "kitchen",
        "attach": ["desk"],
        "when": "2026-12-01T09:00",
        "year": "2026",
        "role": "Design and build",
        "client": "Own project",
        "link": "",
        "tags": "rust, sqlite, self-hosting",
        "body": """Beranda is the site you are reading. One program serves the pages, resizes the photos, holds the comments for approval and backs itself up.

- 16 MB Docker image
- About 2 MiB of memory when idle
- One SQLite file for all the data

The name is Indonesian for a front porch: the part of a house a visitor sees first.
""",
    },
    {
        "title": "Gelang",
        "summary": "Talking to a fitness watch from my own iPhone app, without the maker's software.",
        "thumb": "watch",
        "attach": ["parts"],
        "when": "2026-09-20T09:00",
        "year": "2026",
        "role": "Research and iPhone app",
        "client": "Own project",
        "link": "",
        "tags": "bluetooth, reverse-engineering, swift",
        "body": """Gelang pairs with a fitness watch and reads steps, heart rate and battery level straight from it.

The watch's messages aren't documented, so the project began with a week of reading Bluetooth logs. The pairing handshake now works on a real iPhone.
""",
    },
    {
        "title": "Lavender",
        "summary": "A locked-down Android build for a seven-year-old phone, signed with my own keys.",
        "thumb": "kit",
        "attach": [],
        "when": "2026-08-05T09:00",
        "year": "2026",
        "role": "System build",
        "client": "Own project",
        "link": "",
        "tags": "android, security, hardware",
        "body": """An old phone still makes a good second device if its software can be trusted. Lavender is a current Android build for one, with the bootloader checking my signature instead of the maker's.

Relocking the bootloader with a custom key is the unproven step. The phone accepts the key; I haven't yet closed the lock on a device I can't afford to lose.
""",
    },
]

# (post title, name, email, body)
COMMENTS = [
    ("One binary, one file, one small bill", "Rina", "rina@example.com",
     "How long does the backup take once the photo folder gets big? Mine is around 9 GB."),
    ("One binary, one file, one small bill", "Dimas", "dimas@example.com",
     "I moved my own blog off Postgres last year for the same reason. One file to copy is hard to argue with."),
    ("Ten seconds to send your headers", "Yusuf", "yusuf@example.com",
     "Didn't know axum::serve leaves that timer off. Checked mine and it's the same. Thanks."),
    ("The route that ate my hotspot", "Sari", "sari@example.com",
     "Same thing happened to me on a train last month. I blamed the phone."),
    ("Finder is a harder client than any browser", "Bayu", "bayu@example.com",
     "Does it keep working when the server is offline, or do the folders disappear?"),
]

SETTINGS = {
    "headline": "I build small software and write down what broke.",
    "intro": "Mac and iPhone apps, Rust on the server, and the odd gadget taken apart to see how it talks.",
    "description": "Notes, projects and photos from a software engineer.",
    "about": "I'm a software engineer and mostly write Rust and Swift.\n\nThis site runs on beranda, one program and one SQLite file.",
    "links": "GitHub | https://github.com/your-name",
}


class Site:
    def __init__(self, base):
        self.base = base.rstrip("/")
        self.jar = CookieJar()
        self.http = urllib.request.build_opener(urllib.request.HTTPCookieProcessor(self.jar))

    def send(self, path, data=None, headers=None):
        req = urllib.request.Request(self.base + path, data=data, headers={"Origin": self.base, **(headers or {})})
        try:
            with self.http.open(req, timeout=120) as res:
                return res.geturl(), res.read().decode("utf-8", "replace")
        except urllib.error.HTTPError as e:
            sys.exit(f"{path} answered {e.code}: {e.read().decode('utf-8', 'replace')[:300]}")

    def get(self, path):
        return self.send(path)[1]

    def post(self, path, fields):
        pairs = fields.items() if isinstance(fields, dict) else fields
        return self.send(path, urllib.parse.urlencode(list(pairs)).encode())

    def upload(self, file):
        edge = uuid.uuid4().hex
        kind = "image/png" if file.suffix == ".png" else "image/jpeg"
        body = (
            f'--{edge}\r\nContent-Disposition: form-data; name="file"; filename="{file.name}"\r\nContent-Type: {kind}\r\n\r\n'.encode()
            + file.read_bytes()
            + f"\r\n--{edge}--\r\n".encode()
        )
        headers = {"Content-Type": f"multipart/form-data; boundary={edge}", "Accept": "application/json"}
        return json.loads(self.send("/admin/media", body, headers)[1])[0]


class Api:
    """The same site through its MCP endpoint, signed with an API key."""

    def __init__(self, base, key):
        self.base, self.key, self.calls = base.rstrip("/"), key, 0

    def tool(self, name, args):
        self.calls += 1
        body = {"jsonrpc": "2.0", "id": self.calls, "method": "tools/call", "params": {"name": name, "arguments": args}}
        headers = {"Authorization": f"Bearer {self.key}", "Content-Type": "application/json", "User-Agent": "beranda-seed"}
        req = urllib.request.Request(self.base + "/mcp", data=json.dumps(body).encode(), headers=headers)
        try:
            with urllib.request.urlopen(req, timeout=180) as res:
                result = json.loads(res.read())["result"]
        except urllib.error.HTTPError as e:
            sys.exit(f"{name} answered {e.code}: {e.read().decode('utf-8', 'replace')[:300]}")
        said = result["content"][0]["text"]
        if result.get("isError"):
            sys.exit(f"{name} was refused: {said}")
        return json.loads(said)


def seed_with_key(args, key):
    api = Api(args.base, key)
    if api.tool("list_posts", {})["posts"] and not args.force:
        sys.exit("The site already has posts. Pass --force to add the samples anyway.")
    cache = Path(args.cache)
    cache.mkdir(parents=True, exist_ok=True)

    media = {}
    for name, (_, _, alt) in PHOTOS.items():
        data = base64.b64encode(fetch_photo(cache, name).read_bytes()).decode()
        media[name] = api.tool("upload_media", {"filename": f"{name}.jpg", "data_base64": data, "alt": alt})
        print(f"photo  {name}")

    def fill(body):
        for name, m in media.items():
            address = m["url"][len(api.base):]
            body = body.replace("{" + name + "_alt}", PHOTOS[name][2]).replace("{" + name + "}", address)
        return body

    for kind, entries in (("blog", BLOG), ("work", WORK)):
        for e in entries:
            draft = {
                "kind": kind,
                "title": e["title"],
                "summary": e["summary"],
                "body_md": fill(e["body"]),
                "media_ids": [media[n]["id"] for n in e.get("attach", [])],
                "published_at": e["when"],
                "tags": [t.strip() for t in e["tags"].split(",") if t.strip()],
                "comments_open": True,
            }
            if e["thumb"]:
                draft["thumb_id"] = media[e["thumb"]]["id"]
            for extra in ("role", "client", "year", "link"):
                if e.get(extra):
                    draft[extra] = e[extra]
            post = api.tool("save_draft", draft)
            if e.get("action", "publish") == "publish":
                api.tool("publish_post", {"id": post["id"]})
            print(f"{kind:6} {e['title']}")
            # A key may make 120 requests a minute.
            time.sleep(0.6)

    api.tool("add_to_gallery", {"items": [{"media_id": media[n]["id"], "caption": c} for n, c in GALLERY]})
    print(f"gallery {len(GALLERY)} photos")
    print("Left out: settings text and sample comments. A key can't touch either.")


def fetch_photo(cache, name):
    pid, (w, h), _ = PHOTOS[name]
    file = cache / f"{name}.jpg"
    if not file.exists() or file.stat().st_size < 10_000:
        req = urllib.request.Request(f"https://picsum.photos/id/{pid}/{w}/{h}.jpg", headers={"User-Agent": "seed-script"})
        with urllib.request.urlopen(req, timeout=120) as res:
            file.write_bytes(res.read())
    return file


def field(page, name):
    m = re.search(rf'name="{name}"[^>]*value="([^"]*)"', page)
    return html.unescape(m.group(1)) if m else ""


def main():
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    ap.add_argument("--base", default="http://localhost:8080")
    ap.add_argument("--cache", default="scripts/.seed-cache", help="where downloaded sample photos are kept")
    ap.add_argument("--portrait", help="a photo of you, ideally a PNG with a transparent background")
    ap.add_argument("--force", action="store_true", help="seed even if the site already has content")
    args = ap.parse_args()

    if os.environ.get("BERANDA_API_KEY"):
        return seed_with_key(args, os.environ["BERANDA_API_KEY"])

    site = Site(args.base)
    session = os.environ.get("BERANDA_SESSION")
    if session:
        # Over https the site names its cookie __Host-beranda.
        name = "__Host-beranda" if args.base.startswith("https://") else "beranda"
        site.http.addheaders.append(("Cookie", f"{name}={session}"))
    elif os.environ.get("BERANDA_USER") and os.environ.get("BERANDA_PASSWORD"):
        site.post("/admin/login", {"username": os.environ["BERANDA_USER"], "password": os.environ["BERANDA_PASSWORD"]})
    else:
        sys.exit("Set BERANDA_USER and BERANDA_PASSWORD, or BERANDA_SESSION.")

    url, settings_html = site.send("/admin/settings")
    if "/admin/login" in url:
        sys.exit("Not signed in: check the credentials.")
    if "Nothing is published here yet" not in site.get("/") and not args.force:
        sys.exit("The site already has content. Pass --force to add the samples anyway.")

    cache = Path(args.cache)
    cache.mkdir(parents=True, exist_ok=True)

    media = {}
    for name, (_, _, alt) in PHOTOS.items():
        m = site.upload(fetch_photo(cache, name))
        site.post(f"/admin/media/{m['id']}", {"alt": alt})
        media[name] = m
        print(f"photo  {name}")

    def fill(body):
        for name, m in media.items():
            body = body.replace("{" + name + "_alt}", PHOTOS[name][2]).replace("{" + name + "}", m["url"])
        return body

    slugs = {}
    for kind, entries in (("blog", BLOG), ("work", WORK)):
        for e in entries:
            _, editor = site.post("/admin/posts/new", {
                "kind": kind,
                "title": e["title"],
                "summary": e["summary"],
                "body_md": fill(e["body"]),
                "thumb_id": media[e["thumb"]]["id"] if e["thumb"] else "",
                "media_ids": ",".join(str(media[n]["id"]) for n in e.get("attach", [])),
                "published_at": e["when"],
                "tags": e["tags"],
                "role": e.get("role", ""),
                "client": e.get("client", ""),
                "year": e.get("year", ""),
                "link": e.get("link", ""),
                "comments_open": "1",
                "action": e.get("action", "publish"),
            })
            slugs[e["title"]] = field(editor, "slug")
            print(f"{kind:6} {e['title']}")

    site.post("/admin/gallery/add", {"media_ids": ",".join(str(media[n]["id"]) for n, _ in GALLERY)})
    rows = re.findall(r'name="caption_(\d+)"', site.get("/admin/gallery"))
    captions = []
    for row, (name, caption) in zip(rows[-len(GALLERY):], GALLERY):
        captions += [(f"caption_{row}", caption), (f"alt_{row}", PHOTOS[name][2])]
    site.post("/admin/gallery", captions)
    print(f"gallery {len(GALLERY)} photos")

    settings_html = "".join(site.get(f"/admin/settings?tab={tab}") for tab in ("home", "about", "site", "icons"))
    current = {k: field(settings_html, k) for k in ("name", "email", "utc_offset", "lang", "portrait_id", "icon_id", "share_id")}
    if args.portrait:
        p = site.upload(Path(args.portrait))
        site.post(f"/admin/media/{p['id']}", {"alt": f"Portrait of {current['name']}"})
        current["portrait_id"] = p["id"]
    site.post("/admin/settings", {**current, **SETTINGS, "utc_offset": current["utc_offset"] or "+07:00", "comments_enabled": "1"})
    print("settings")

    if "turnstile" in site.get(f"/blog/{slugs[COMMENTS[0][0]]}"):
        print("comments skipped: the site asks commenters for a human check")
        return

    forms = []
    for title, name, email, body in COMMENTS:
        path = f"/blog/{slugs[title]}"
        page = site.get(path)
        forms.append((path, {"name": name, "email": email, "body": body, "website": "", "ts": field(page, "ts"), "sig": field(page, "sig")}))
    time.sleep(4)  # the site refuses comments sent within three seconds of loading the form
    for action, fields in forms:
        site.post(action, fields)
    waiting = sorted({int(i) for i in re.findall(r'action="/admin/comments/(\d+)"', site.get("/admin/comments"))})
    for cid in waiting[:-1]:
        site.post(f"/admin/comments/{cid}", {"action": "approve", "back": "/admin/comments"})
    print(f"comments {len(waiting)} sent, {max(len(waiting) - 1, 0)} approved, 1 left waiting")


if __name__ == "__main__":
    main()
