# How it protects itself

- One owner, and authors the owner invites. Passwords are hashed with
  Argon2id; sessions are random tokens stored only as SHA-256 hashes, in an
  `HttpOnly`, `SameSite=Lax` cookie.
- Authors reach their own posts, the media library and their own account.
  Settings, comments, backups, API keys and other accounts answer 403.
- Invitation and reset links are random, stored only as hashes, work once and
  expire (seven days and one hour). Their pages are never cached. Changing a
  username or e-mail address needs the current password.
- The forgot-password page says the same thing whether or not the account
  exists. A reset keeps two-step sign-in on.
- Two-step sign-in with any authenticator app (TOTP), off until you turn it on
  under Settings. A code works once. Eight recovery codes cover a lost phone.
- Settings lists every signed-in device and can sign any of them out.
- Passkeys (WebAuthn, ES256) are checked against this site's own origin and
  host, need the device's fingerprint, face or PIN, and each challenge works
  once for five minutes. A signature counter that goes backwards is refused.
  Adding one needs the password again, plus a code when two-step sign-in is on.
  A passkey that fails counts against the same limit as a wrong password.
- A subscriber's address is stored only after it confirms. Confirm and
  unsubscribe links carry a token derived from the site's secret, so nothing
  per-address has to be kept to check them. The form answers the same way
  whether or not the address was already on the list.
- Stats store no address, browser name or identifier, only totals per day.
- API keys cannot reach passkeys, subscribers or stats.
- Sign-in allows five wrong attempts per address every 15 minutes, counts wrong
  two-step codes the same way, and can e-mail you when an address is blocked
  and after every sign-in.
- Optional Cloudflare Turnstile on sign-in and comments.
- API keys are checked before the request body is read, never accepted from
  a cookie or the address, limited to the permissions ticked, and always expire.
- Every request that changes something must come from the site's own origin.
- A strict Content-Security-Policy: no inline scripts or styles, nothing loaded
  from other hosts except images and video you link to. With a Google
  Analytics ID set, public pages allow Google's tag; the admin still doesn't.
- The mail server's password is never sent back to the browser, and only TLS
  or STARTTLS connections are offered.
- Uploads are identified by their first bytes, not their name. Photos are
  re-encoded, so the original file never reaches visitors.
- Comments are plain text, escaped on output. A hidden field, a signed timestamp
  and a per-address limit keep most scripts out, and nothing is public until
  approved.
- Drafts and future-dated posts return 404 to everyone but the signed-in owner
  and the post's own author, and stay out of search, tag pages and the feed.
- A client gets 10 seconds to send its headers and may stall for at most 30
  seconds mid-upload. At most 512 connections are open at once.
- Failed and successful sign-ins, lockouts, refused cross-origin requests and
  password changes each write one line to stderr, starting with a timestamp and
  `security event=`. `docker compose logs beranda | grep security` shows them.
