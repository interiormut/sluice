# Sluice

A desktop app that downloads lists of URLs through a WireGuard VPN,
fail-closed. You paste links; the downloads run in a separate daemon,
`sluiced`, which lives in its own network namespace. That namespace has only
`lo` and `wg0`, so if the tunnel drops, the daemon has no route anywhere
rather than falling back to your real connection.

The design and the API contract are in [`docs/api.md`](docs/api.md). Build
notes and decisions are in [`docs/plan.md`](docs/plan.md).

Linux only. WireGuard only: you need a `.conf` file from your VPN provider
(for Proton, download it from the website).

## Install

From a release:

```sh
tar xf sluice-<version>-linux-x86_64.tar.gz
sudo ./sluicectl install
```

Then log out and back in once, so your user's new `sluice` group membership
applies. Install the desktop app (AppImage or `.deb`) from the same release,
open it, and choose your WireGuard `.conf` under **VPN**.

Running `install` again is safe, and it's also how you upgrade by hand.
The app can update both itself and the daemon side with one click.

`sudo sluicectl uninstall` removes everything except your downloads
(`/srv/sluice`) and the WireGuard config (`/etc/sluice`); add `--purge` to
remove those and the `sluice` user too.

### What `install` does, as plain commands

If you'd rather do it by hand, run these from a source checkout, next to the
built `sluiced` and `sluicectl`:

```sh
# Binaries
sudo install -m 0755 sluiced sluicectl /usr/local/bin/

# System files (the same ones sluicectl embeds)
sudo install -m 0644 packaging/sysusers.conf /etc/sysusers.d/sluice.conf
sudo install -m 0644 packaging/tmpfiles.conf /etc/tmpfiles.d/sluice.conf
sudo install -m 0644 packaging/sluice-netns.service packaging/sluiced.service /etc/systemd/system/
sudo install -m 0644 packaging/local.sluice.policy /usr/share/polkit-1/actions/local.sluice.policy

# User and group "sluice"; /srv/sluice (2750) and /etc/sluice (0700)
sudo systemd-sysusers /etc/sysusers.d/sluice.conf
sudo systemd-tmpfiles --create /etc/tmpfiles.d/sluice.conf

# Let your desktop user reach the daemon's socket (log out and in afterwards)
sudo usermod -aG sluice "$USER"

# Start everything, now and at boot
sudo systemctl daemon-reload
sudo systemctl enable sluice-netns.service sluiced.service
sudo systemctl restart sluice-netns.service sluiced.service
```

To set the WireGuard config without the app:

```sh
sudo sluicectl set-config < ~/Downloads/your-provider.conf
```

It accepts only `PrivateKey`, `Address`, `DNS` and `MTU` under
`[Interface]`, and `PublicKey`, `PresharedKey`, `Endpoint`, `AllowedIPs` and
`PersistentKeepalive` under `[Peer]`. Hooks such as `PostUp` are refused,
since they would run as root.

### Check that it's fail-closed

Do this once after installing, with the VPN up. The URL is an IP address on
purpose: `ip netns exec` uses the host's name resolution, which on systemd
machines can reach systemd-resolved through a Unix socket and so leave the
namespace. With an IP literal, no name lookup happens.

```sh
# Inside the namespace, traffic goes through the tunnel (ip= is the VPN's):
sudo ip netns exec sluice curl -s https://1.1.1.1/cdn-cgi/trace | grep ip=

# Take the tunnel down; nothing may get out any more:
sudo ip -n sluice link set wg0 down
sudo ip netns exec sluice curl -s -m 10 https://1.1.1.1/cdn-cgi/trace || echo "blocked, as it should be"

# Bring it back:
sudo systemctl restart sluice-netns.service
```

## Files

| Path | What |
| --- | --- |
| `/usr/local/bin/sluiced`, `/usr/local/bin/sluicectl` | The daemon and the root tool |
| `/etc/sluice/wg.conf` | WireGuard config, `root:root` `0600` |
| `/etc/sluiced.toml` | Optional daemon config: download folder, concurrency, exit-IP URL, TCP listener |
| `/srv/sluice` | Downloads (group-readable by `sluice`), and the queue in `.sluice/` |
| `/run/sluiced/sluiced.sock` | The API socket, `sluice:sluice` `0660` |
| `/run/sluice-netns/status.json` | Handshake and DNS, written by the namespace service |

## Development

Rust (workspace at the repo root) and Bun:

```sh
bun install
cargo test --workspace     # all Rust tests; none need root
bun run build && bun run lint
bun run dev                # the UI in a browser, against a mock daemon
                           # (open /?demo for sample downloads)
bun tauri dev              # the real app
```

| Path | What |
| --- | --- |
| `crates/proto` | Types shared by everything: the API's JSON shapes, paths, exit codes |
| `crates/daemon` | `sluiced` |
| `crates/ctl` | `sluicectl` |
| `src-tauri` | The app's Rust side: daemon client, commands, pkexec, updater |
| `src` | The React UI |
| `packaging` | systemd units, sysusers/tmpfiles entries, polkit policy |

Release builds that can update themselves need `SLUICE_RELEASE_REPO`
(`owner/name`), `SLUICE_UPDATE_PUBKEY` (minisign key for `sluicectl`) and
`SLUICE_UPDATER_PUBKEY` (the Tauri updater's key) set at build time. See
`docs/plan.md`.
