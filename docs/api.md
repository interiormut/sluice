# Sluice API (proposal)

Status: **approved** (2026-12-05).

## Architecture

Everything runs on the Arch PC.

```
 root network namespace                      │  "sluice" namespace: lo + wg0 only
 desktop user                                │  user "sluice", systemd sandbox
                                             │
 ┌──────────── Tauri app ─────────────┐      │  ┌────────── sluiced ──────────┐
 │ Webview (React)                    │      │  │ HTTP/1.1 + JSON + SSE       │
 │   │ invoke() / events (layer 2)    │ Unix │  │ fetches URLs through wg0    │
 │   ▼                                │ socket  │ writes files to /srv/sluice │
 │ Tauri core (Rust): daemon client   │ ─────┼─►│                             │
 └────────────────────────────────────┘      │  └─────────────────────────────┘
```

- **sluiced** is the only process that touches the internet. It runs as
  `sluice` inside the `sluice` network namespace, whose only interfaces are `lo` and
  `wg0`, so it's fail-closed by construction: if the tunnel drops, it has no
  route at all.
- **The app reaches it over a Unix socket.** A Unix socket with a filesystem
  path works across network namespaces, while TCP doesn't: `127.0.0.1` inside
  `sluice` is a different loopback from the PC's. Bridging the namespaces with a
  veth pair would give TCP a path in, but it would also add a route out of the
  namespace, which weakens the fail-closed guarantee. So the socket is the
  local transport.
- **The Tauri app** has no network access of its own beyond reaching the
  daemon. The webview talks only to Tauri's Rust side, and the Rust side talks
  to the daemon.
- Layer 1 is the real contract. Layer 2 mirrors it inside the app.

Proposed repository layout (a Cargo workspace):

| Path | What it is |
| --- | --- |
| `crates/proto` | Shared Rust types (`Download`, `Vpn`, requests, events), used by every side |
| `crates/daemon` | `sluiced` (axum) |
| `crates/ctl` | `sluicectl`, the root-only tool: sets the WireGuard config and runs the namespace service |
| `src-tauri` | Tauri app: daemon client plus the commands in layer 2 |
| `packaging` | systemd units, `sysusers.d`, `tmpfiles.d` and polkit policy, embedded into `sluicectl` at build time |
| `src` | React UI |

---

## Layer 1: daemon API

HTTP/1.1 with JSON bodies, under `/api`. Breaking changes bump the `v1` prefix.

### Transports

The same API runs over either transport. The daemon listens on any
combination of them.

| Transport | Default | Who can connect |
| --- | --- | --- |
| **Unix socket**, e.g. `/run/sluiced/sluiced.sock` | On | Decided by file permissions: socket `sluice:sluice`, mode `0660`. Add the desktop user to the `sluice` group. No token. |
| **TCP**, e.g. `127.0.0.1:7878` | Off | Requires `Authorization: Bearer <token>` on every request. Bind only to loopback or a private tunnel address, never a public interface. Not reachable from the PC while the daemon is inside the `sluice` namespace; it's there for a daemon that runs elsewhere later, such as the Pi. |

For **remote use**, the recommended setup is to forward the Unix socket over
SSH instead of opening TCP at all:

```sh
ssh -N -L /tmp/sluiced.sock:/run/sluiced/sluiced.sock host
```

The app then connects to the local socket as if the daemon were local, with
SSH providing encryption and authentication. TCP with a token exists for setups
where SSH isn't available, for example a WireGuard address.

### Download object

```ts
type Download = {
  id: string                // daemon-assigned, opaque
  url: string               // exactly what the user pasted
  host: "direct" | "fuckingfast" // which host handler owns it; see "Host handlers"
  resolvedUrl: string | null // the file's real URL; equals url for "direct"
  filename: string | null   // sanitized; known after resolving or once headers arrive
  status: "queued" | "resolving" | "downloading" | "waiting" | "done" | "failed" | "canceled"
  bytesReceived: number
  bytesTotal: number | null // null when the server sends no Content-Length
  resumable: boolean        // the server accepts Range requests
  error: string | null      // last error; set for "waiting" and "failed"
  nextRetryAt: string | null // ISO 8601; set while "waiting"
  createdAt: string         // ISO 8601
}
```

Statuses:

- `resolving`: the host handler is turning a page link into the file's real
  URL. Direct links skip this.
- `waiting`: a network error such as the tunnel dropping, a timeout or a
  `5xx`. The daemon retries on its own with backoff (capped at about 5
  minutes) and never gives up, so a day of VPN reconnects is fine. It resumes
  from `bytesReceived` when `resumable` is true, otherwise it restarts.
- `failed`: an error that retrying won't fix: a `4xx` other than `408`/`429`,
  an invalid URL, a blocked target, a full disk, or a host handler that no
  longer understands the site. Only a manual retry restarts it. Exception: a
  `403`/`404`/`410` on a resolved URL first triggers one fresh resolve, since
  the link has probably expired. Only if the fresh link fails too does the
  download become `failed`.
- Downloads survive a daemon restart: the queue and partial files are kept in
  `/srv/sluice`, and unfinished downloads pick up where they stopped.

### Errors

Every non-2xx response has this body:

```json
{ "error": { "code": "invalid_url", "message": "...", "details": {} } }
```

Codes: `invalid_url`, `blocked_target`, `not_found`, `conflict`,
`unauthorized`, `internal`.

A request body that isn't valid JSON of the right shape gets `400
invalid_url`. An unknown path or method gets `404 not_found`.

The `error` string on a `Download` is a message for people, not one of these
codes.

### Endpoints

#### `GET /api/v1/health`

- `200` → `{ "version": "0.1.0", "api": 1 }`. The app calls this on connect
  and refuses to continue if `api` doesn't match.

#### `POST /api/v1/downloads`

Queue one or more URLs: `{ "urls": ["https://example.com/a.zip"] }`

- `201` → `{ "downloads": Download[] }`, one per URL, in the same order.
- `400 invalid_url` if any URL isn't `http`/`https`. Nothing is queued.
- `400 blocked_target`: see "Target filtering" below. Nothing is queued.

#### `GET /api/v1/downloads`

- `200` → `{ "downloads": Download[] }`, newest first.

#### `POST /api/v1/downloads/{id}/cancel`

Stops a queued or running download and deletes its partial file.

- `200` → `Download`. `404 not_found`. `409 conflict` if it already finished.

#### `POST /api/v1/downloads/{id}/retry`

Re-queues a `failed` or `canceled` download, or makes a `waiting` one try
now. It resumes when possible. A canceled download restarts from zero, since
canceling deletes its partial file.

- `200` → `Download`. `404 not_found`. `409 conflict` otherwise.

#### `DELETE /api/v1/downloads/{id}`

Removes the entry from the list, canceling it first if needed. A finished
file stays on disk.

- `204`. `404 not_found`.

#### `GET /api/v1/events`

Server-Sent Events.

| Event | Data | When |
| --- | --- | --- |
| `snapshot` | `{ "downloads": Download[] }` | Right after connecting |
| `upsert` | `Download` | An entry is added or changes |
| `remove` | `{ "id": string }` | An entry is deleted |
| `vpn` | `Vpn` | Right after connecting, and whenever the VPN status changes |

Progress `upsert`s are throttled to about 4 per second per download. Every
event has an `id`. On reconnect the client simply receives a fresh
`snapshot` and `vpn`; there's no replay.

#### `GET /api/v1/vpn`

- `200` → `Vpn`. See "VPN" below.

### Host handlers

Every pasted URL goes to the first handler that claims it. All handler traffic
runs inside the daemon, so it goes through the tunnel like the download itself.

| Handler | Claims | What it does |
| --- | --- | --- |
| `fuckingfast` | `https://fuckingfast.co/<path>` | Fetches the page for the filename (first `span.text-xl`), then sends `POST https://fuckingfast.co/f<path>/go` with browser-like `Origin`, `Referer` and `User-Agent` headers. Reads the file URL from the `Hx-Redirect` response header. |
| `direct` | Every other `http`/`https` URL | Uses the URL as-is. |

- If the page or header a handler expects is missing, the download becomes
  `failed` with the message "the fuckingfast handler doesn't understand this
  page any more", not `waiting`, so a site change doesn't retry forever.
- A real file URL copied from a browser goes through `direct`. That's the
  fallback when a handler is broken.
- The `fuckingfast` handler is based on an open-source client
  (FirasSharp/ffclient) and hasn't been tested against the live site yet.
  Whether its file URLs support Range requests, and how long they stay valid,
  still has to be checked.
- Adding a host means adding a handler; the API doesn't change.

### Filenames

Every filename is sanitized, whether it came from a page, a
`Content-Disposition` header or the URL. The daemon removes path separators,
`..`, control characters and leading dots, and limits the length to 255
bytes. If a file with that name exists, it adds ` (1)`, ` (2)`, … rather than
overwriting. Partial downloads are written as `<name>.part` and renamed when
complete.

### VPN

```ts
type Vpn = {
  state: "unconfigured" | "up" | "down" | "unsafe"
  server: string | null           // Endpoint from the config, e.g. "1.2.3.4:51820"
  lastHandshakeAt: string | null  // ISO 8601
  exitIp: string | null           // last IP seen by the exit-IP check
  exitIpCheckedAt: string | null
  problems: string[]              // why the self-check failed; empty when it passes
}
```

| State | Meaning | Downloads |
| --- | --- | --- |
| `unconfigured` | No WireGuard config has been set (per the status file); the namespace has only `lo`, which the self-check accepts in this state | New ones are accepted and stay `queued` |
| `up` | Self-check passes and the last handshake is under 3 minutes old | Run |
| `down` | Self-check passes but there's no recent handshake | Go `waiting` and retry, as for any network error |
| `unsafe` | The self-check failed | Stopped and kept `waiting` until it passes |

Where the information comes from:

- **Self-check:** done by the daemon at start-up, every 60 seconds, and
  whenever a download goes `waiting`. It reads its own namespace over netlink,
  which needs no privileges, and passes only when the interfaces are exactly
  `lo` and `wg0` and every route goes through `wg0`. The namespace already
  guarantees this; the self-check catches a broken setup instead of trusting
  it.
- **Handshake and server:** reading WireGuard's state needs root, so
  `sluice-netns.service` writes them every 10 seconds to
  `/run/sluice-netns/status.json`, readable by the `sluice` group.
  The config gets `PersistentKeepalive = 25` added if it lacks one, so an
  idle tunnel still handshakes and "down" means down.
- **Exit IP:** fetched through the tunnel from a configurable URL (default
  `https://ifconfig.me/ip`) every 10 minutes and after every reconnect. Only
  a Proton address can ever be seen there, so it's shown for your reassurance.

### DNS

The daemon resolves names itself, with a built-in resolver pointed at the
in-tunnel DNS server, taken from the WireGuard config's `DNS` line. It never calls the
system resolver (`getaddrinfo`). On systemd machines, the system resolver can
reach systemd-resolved over a Unix socket, and Unix sockets cross namespaces,
which would send lookups over the real connection. The `resolv.conf` and
`nsswitch.conf` binds from the original setup stay in the unit as a second
layer.

### Target filtering

Anyone who can submit URLs can make the daemon fetch them. Inside the namespace
there's no route to your LAN, so LAN services are already unreachable. What the
daemon can still reach is the namespace's own loopback and Proton's internal
addresses, such as its DNS server. By default the daemon refuses URLs whose
host resolves to loopback, link-local, private (RFC 1918 / ULA) or CGNAT
ranges, and it re-checks after each redirect. A config option can allow
specific ranges.

### Downloaded files

Files are owned by `sluice`. To let the desktop user open them, the download
folder should be group-readable by `sluice` (setgid directory, umask
`0027`).

---

## Layer 2: Tauri commands and events

What the React UI calls through `@tauri-apps/api`. Payloads use the same
`Download` type, so the UI never sees transports or tokens.

### Connection

```ts
type Connection =
  | { kind: "unix"; path: string }
  | { kind: "tcp"; host: string; port: number; token: string }

type ConnectionState =
  | { state: "disconnected" }
  | { state: "connecting" }
  | { state: "connected"; daemonVersion: string }
  | { state: "error"; message: string }
```

The app saves the connection in its config, defaulting to the Unix socket
path. The TCP token is stored in the OS keyring, not the config file.

### Commands

| Command | Arguments | Returns |
| --- | --- | --- |
| `connection_get` | | `Connection` (token omitted) |
| `connection_set` | `Connection` | `ConnectionState`; reconnects |
| `connection_state` | | `ConnectionState`, for a UI that starts after the first `connection://state` event |
| `downloads_list` | | `Download[]` |
| `downloads_add` | `{ urls: string[] }` | `Download[]` |
| `download_cancel` | `{ id }` | `Download` |
| `download_retry` | `{ id }` | `Download` |
| `download_remove` | `{ id }` | nothing |
| `vpn_status` | | `Vpn` |
| `vpn_set_config` | `{ path }` | `Vpn`, once the daemon is back |
| `vpn_clear_config` | | `Vpn` |
| `update_check` | | `UpdateInfo \| null` |
| `update_install` | | nothing; the app restarts (see "Updates") |

Failures reject with the daemon's `{ code, message }`, plus
`daemon_unreachable` when the daemon can't be reached. The `vpn_*_config`
commands can also reject with `auth_canceled` (the password prompt was
dismissed) and `invalid_config` (the message lists what was wrong).

`vpn_set_config` and `vpn_clear_config` don't go through the daemon, because
the daemon can't change anything outside its sandbox. See "VPN management".

```ts
type UpdateInfo = { version: string; currentVersion: string; notes: string | null }
```

`update_check` returns `null` when there's no newer release, and also when
the build has no update configuration (see "Updates"). `update_install`
rejects with `conflict` when there's nothing to install, and with
`auth_canceled` if the password prompt for the daemon side is dismissed.

### Events

| Event | Payload |
| --- | --- |
| `connection://state` | `ConnectionState` |
| `downloads://snapshot` | `Download[]` |
| `downloads://upsert` | `Download` |
| `downloads://remove` | `{ id }` |
| `vpn://status` | `Vpn` |

The Tauri core holds one SSE connection to the daemon, re-emits its events,
and reconnects with backoff when it drops.

---

## VPN management

The app sets up and manages the VPN. The user only supplies a WireGuard
`.conf` file, downloaded from their Proton account (or any WireGuard
provider). Linux only.

### Distribution and install

Releases are published on GitHub Releases. Each release has:

- `sluice-<version>-linux-x86_64.tar.gz`: the daemon side, a flat tarball
  holding exactly the regular files `sluiced` and `sluicectl`.
- The desktop app as an AppImage, built by Tauri, with its updater
  signature (`.AppImage.sig`). No `.deb`.
- `SHA256SUMS` covering the tarball and the AppImage, and
  `SHA256SUMS.minisig`, a minisign signature over it.
- `latest.json`, the Tauri updater's manifest.

One minisign key signs both `SHA256SUMS` and the AppImage. Its public key is
built into `sluicectl` and the app; a build without it can't update itself.

Install is manual, in two commands:

```sh
tar xf sluice-<version>-linux-x86_64.tar.gz
sudo ./sluicectl install
```

`sluicectl install` copies both binaries to `/usr/local/bin` and writes the
system files below, which are embedded in `sluicectl`, so the tarball holds
nothing else. It adds the user who ran `sudo` (`$SUDO_USER`) to the `sluice`
group and enables both services. It's safe to run again, and that is also how
you upgrade. `sudo sluicectl uninstall` removes everything except `/srv/sluice`
and `/etc/sluice`, unless `--purge` is given.

| File | What it does |
| --- | --- |
| `/etc/sysusers.d/sluice.conf` | Creates user and group `sluice` |
| `/etc/tmpfiles.d/sluice.conf` | `/srv/sluice` (`sluice:sluice`, `2750`), `/etc/sluice` (`root:root`, `0700`) |
| `/etc/systemd/system/sluice-netns.service` | Runs as root: `sluicectl netns`. Always creates the `sluice` namespace with `lo`, so the daemon can start and report `unconfigured`. Adds `wg0` from `/etc/sluice/wg.conf` when one exists, writes the status file, and tears everything down on stop. |
| `/etc/systemd/system/sluiced.service` | Runs the daemon as `sluice:sluice` with `NetworkNamespacePath=/run/netns/sluice`, a systemd sandbox, `RuntimeDirectory=sluiced` and `UMask=0027`. `BindsTo=` and `After=` the namespace service, so it stops whenever the namespace goes away; the namespace service has `Upholds=sluiced.service` to bring it back. Stop the namespace unit, not `sluiced`, to stop Sluice. |
| `/usr/share/polkit-1/actions/local.sluice.policy` | Action for `/usr/local/bin/sluicectl` with `auth_admin`: a password on every config change. |

The added user has to log out and back in once for the group to apply. Until
then the app reports that it can't open the socket and says why.

Everything `install` does is listed in the README as plain commands too, for
people who'd rather run them by hand.

### Updates

Updating is one click in the app and one password prompt; there's nothing to
do by hand.

1. The app checks GitHub Releases at start-up and every 24 hours. These checks
   go out over the normal connection, not the tunnel: they only reveal that
   Sluice is installed, never what it downloads.
2. When there's a new version (`update_check`), the app shows an Update
   button. Clicking it:
   - updates the app itself with Tauri's updater (signed; AppImage), then
   - runs `pkexec /usr/local/bin/sluicectl update --to <version>`, then
   - restarts the app (`update_install`).
3. `sluicectl update` downloads that release's tarball, checks its signature
   against the public key built into the *currently installed* `sluicectl`,
   and refuses on any mismatch. It then does exactly what `install` does:
   replaces the binaries, rewrites the system files, reloads systemd and
   restarts both services.
4. Downloads continue after the restart: the queue is saved, and partial
   files resume.

`sudo sluicectl update` does the same from a terminal, for the latest version.
A release always updates the app and daemon together. If they still end up
on different API versions, the app shows "update needed" instead of
misbehaving.

### Setting the config

`vpn_set_config` runs `pkexec /usr/local/bin/sluicectl set-config`, passing the
file's contents on standard input. Root never opens a path chosen by the
user. `sluicectl` then:

1. **Validates strictly.** One `[Interface]` with `PrivateKey`, `Address` and
   optionally `DNS` and `MTU`; one or more `[Peer]` with `PublicKey`,
   `Endpoint`, `AllowedIPs` and optionally `PresharedKey` and
   `PersistentKeepalive`. Any other key, including `PreUp`, `PostUp`,
   `PreDown`, `PostDown`, `Table` and `SaveConfig`, is rejected. The `*Up` and
   `*Down` hooks run shell commands as root, so they're never accepted. Error
   messages name keys and line numbers, never values, so a private key is
   never echoed.
2. Adds `PersistentKeepalive = 25` if missing, and uses `10.2.0.1` if there's
   no `DNS` line.
3. Writes `/etc/sluice/wg.conf` atomically, `root:root`, mode `0600`.
4. Restarts `sluice-netns.service` and `sluiced.service`.

Exit codes: 3 means the config was rejected (standard error lists each
problem), 4 means not run as root. 126 and 127 come from pkexec (prompt
dismissed, no polkit agent).

`vpn_clear_config` runs `sluicectl clear-config`, which deletes the file
and restarts both services. Downloads then stay `queued` or `waiting` until a
new config is set.

### Limits

- WireGuard only. A Proton username and password are for OpenVPN, which this
  setup doesn't support. The `.conf` has to be downloaded from the Proton
  website, since there's no official API to fetch it.
- On Proton Free, the tunnel counts as your one device. Don't run the Proton
  app on the PC at the same time.
- The fail-closed test from the original setup (bring `wg0` down, check that
  nothing gets out) should be run once by hand after installing.

## Not part of the contract

- Destination folder, concurrency limit and the exit-IP URL: daemon config,
  in `/etc/sluiced.toml` (optional; the daemon can't read `/etc/sluice`).
