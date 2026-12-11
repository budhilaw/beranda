# API keys and MCP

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
| Publish | `publish_post`, `unpublish_post`, `add_to_gallery`, `remove_from_gallery`, editing live posts |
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
