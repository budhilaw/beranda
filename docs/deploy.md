# Deploying

## Docker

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

## Putting it online

beranda speaks plain HTTP. Put a proxy that handles TLS in front of it. With
Caddy that is the whole config:

```
example.com {
    reverse_proxy 127.0.0.1:8080
}
```

Then set `BERANDA_BASE_URL=https://example.com` and `BERANDA_TRUST_PROXY=1`.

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

## Automatic deploys

Every push to `main` that passes the checks is built, pushed to
`ghcr.io/<owner>/beranda` and signed by the workflow. The server fetches it by
itself, so GitHub holds no key, address or password for the server, and nothing
has to be opened to the internet for it.

On the server, `deploy/beranda-update` runs from a timer every two minutes. It:

1. pulls the image and reads its digest,
2. checks with [cosign](https://github.com/sigstore/cosign) that the image was
   signed by this repository's `ci.yml` on `main`, and stops if not,
3. writes the digest to `compose.override.yaml` and restarts the site,
4. goes back to the previous image if the new one is not healthy in a minute,
   and does not try that image again.

To set it up, install Docker and cosign, then:

```sh
install -m 755 deploy/beranda-update /usr/local/bin/
install -m 644 deploy/beranda-update.conf /etc/          # then edit it
install -m 644 deploy/beranda-update.service deploy/beranda-update.timer /etc/systemd/system/
systemctl daemon-reload
systemctl enable --now beranda-update.timer
```

`journalctl -u beranda-update` shows each change. The package on ghcr.io must
be public, or the server needs `docker login` with a token that can read it.
Anyone who can push to `main` can deploy, so protect that branch.
