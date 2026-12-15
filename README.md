![GitHub Downloads (all assets, all releases)](https://img.shields.io/github/downloads/ho3einwave/better-dns-jumper/total?style=for-the-badge&color=blue)
![GitHub Actions Workflow Status](https://img.shields.io/github/actions/workflow/status/ho3einwave/better-dns-jumper/release.yml?style=for-the-badge)
![GitHub package.json dynamic](https://img.shields.io/github/package-json/version/ho3einwave/better-dns-jumper?style=for-the-badge)
![GitHub Repo stars](https://img.shields.io/github/stars/ho3einwave/better-dns-jumper?style=for-the-badge&logo=github&color=%23f7d000)


# Better DNS Jumper

A fast, modern DNS manager built with **Tauri (Rust + React)**. Switch DNS servers, manage network interfaces, and route queries through encrypted DNS protocols — all from a clean, lightweight interface. Runs on **Windows and Linux**.

![Better DNS Jumper](assets/app.png)

## Installation

### Download

Grab the latest version from the **[Releases](https://github.com/Ho3einWave/better-dns-jumper/releases)** page.

### System requirements

Better DNS Jumper runs on **Windows 10 or newer** and on **Linux** (64-bit). Changing DNS
settings needs administrator rights on either platform; how it asks for them differs.

#### Windows

Administrator rights are required and Windows prompts on launch.

| Windows version | Status |
| --- | --- |
| 10 build 18362 (1903) and newer, and 11 | Full support, including IPv6 leak protection |
| 10 build 10240 – 17763 (1507 – 1809, incl. LTSC 2019) | Works; IPv4-only DNS switching |
| 8.1 and older | Not supported |

Two separate limits are at work here.

**Why Windows 10 at all.** The Rust standard library links `ProcessPrng` and
`WaitOnAddress` into every binary built for the default `x86_64-pc-windows-msvc` target.
Those are Windows 10 and Windows 8 APIs respectively, and Windows resolves such imports
when it loads the executable — so on older systems the app cannot start at all. Reaching
Windows 7 would mean building against the tier-3 `x86_64-win7-windows-msvc` target.

**Why 1903 for IPv6.** Closing the IPv6 DNS leak needs `SetInterfaceDnsSettings`, added
in Windows 10 1903. The app resolves that function at runtime rather than importing it,
so older Windows 10 builds still launch and fall back to WMI — which can only configure
IPv4 name servers. On those systems a machine with IPv6 DNS keeps sending IPv6 queries to
its original resolver while the app is active. This is detected at startup and recorded
in the log.

The UI runs on Microsoft **WebView2**, preinstalled on Windows 11 and current Windows 10.
On older Windows 10 builds it may need installing separately.

#### Linux

Distributed as a `.deb` and an `.rpm`, both of which declare their dependencies:
**WebKitGTK 4.1**, GTK 3, and **polkit**.

Rather than running the whole GUI as root, the app ships a small privileged helper and
starts it through `pkexec` the first time you change something — you get your desktop's
normal authentication dialog, roughly the equivalent of a UAC prompt. The helper does
three things and nothing else: configure DNS, bring a link up or down, and open the DNS
proxy's port 53 sockets. It exits when the app does. Starting the app with `sudo` skips
the helper entirely and does the same work in-process.

How DNS is configured depends on what manages it on your system, which is detected at
startup:

| Detected | How DNS is applied | Per-interface? |
| --- | --- | --- |
| **systemd-resolved** (the `127.0.0.53` stub is in `/etc/resolv.conf`) | `resolvectl dns` / `resolvectl revert` | Yes |
| **NetworkManager** (it generated `/etc/resolv.conf`) | `nmcli device modify` / `nmcli device reapply` | Yes |
| **resolvconf** (a real one, not systemd's `resolvectl` shim) | `resolvconf -a` / `-d` | No — system-wide |
| nothing else | `/etc/resolv.conf` is rewritten, with the original backed up | No — system-wide |

On the first two — which covers most desktop installs — behaviour matches the Windows
build exactly. On the other two there is only one DNS configuration for the whole
machine, so a change made against one interface applies to all of them; the app says so
in a banner rather than pretending otherwise.

Changes made through systemd-resolved and NetworkManager are runtime-only and are undone
when the link reconnects. That is deliberate: nothing is written into your saved network
profiles, so uninstalling the app can never leave your machine pointed at a resolver that
no longer exists.

**Updates.** There is no in-app updater on Linux — install new versions from the
[Releases](https://github.com/Ho3einWave/better-dns-jumper/releases) page.

Tauri's updater supports only the AppImage format on Linux, and the AppImage cannot
currently be built: `appimagetool` requires an icon at the AppDir root named after the
`Icon=` entry in the desktop file, Tauri writes that entry from the binary name
(`better-dns-jumper`) but names the icon after the product name (`Better DNS Jumper.png`),
and its `bundle.linux.appimage.files` option cannot place a file at the AppDir root to
bridge the two. Copying the icon in by hand does produce a working AppImage, but one built
outside the bundler gets no updater signature, so it would not enable updates anyway.

## Features

* **Multi-Protocol DNS Support**

  * Traditional DNS (UDP/TCP)
  * DNS-over-HTTPS (DoH) — encrypted via HTTPS
  * DNS-over-TLS (DoT) — encrypted via TLS
  * DNS-over-QUIC (DoQ) — encrypted via QUIC
  * DNS-over-HTTP/3 (DoH3) — encrypted via HTTP/3
  * Local DNS proxy on `127.0.0.2:53` (UDP and TCP) forwards queries to the selected
    encrypted server, so truncated responses retry correctly
  * **IPv6 leak protection** — IPv6 name servers are redirected to the proxy too, instead
    of quietly continuing to reach your ISP's resolver

* **Server Management**

  * 30+ built-in servers from Cloudflare, Google, Quad9, AdGuard, ControlD, and more
  * Tabbed server browser with protocol filtering (All / DNS / DoH / DoT / DoQ / DoH3)
  * Search servers by name, address, or tag
  * Auto-ping with latency badges for all servers
  * Custom server support with per-protocol validation
  * Tag-based organization with chip input
  * Restore defaults to reset server list

* **Network Management**

  * View and select network interfaces
  * Auto-detect best interface, over IPv6 or IPv4
  * Set / clear DNS per interface
  * Enable / disable adapters
  * Instant reaction to network changes — plugging in a cable or switching Wi-Fi updates
    the UI immediately rather than on a timer
  * DNS is restored automatically on exit, and any leftover proxy address from an unclean
    shutdown is swept on the next launch

* **DNS Rules**

  * Custom DNS rules to block or redirect traffic
  * Useful for ad blocking and SNI proxy configurations

* **Tools**

  * Clear DNS cache
  * Reset DNS settings
  * DNS query logging
  * **Application log viewer** — searchable, level-filtered, with a live toggle; the same
    lines are written to a single rotating file for bug reports
  * Auto-start on boot
  * Auto-update

* **UI**

  * Modern dark UI (React + HeroUI)
  * Smooth animations (Framer Motion)
  * Persistent window state
  * Failures surface the actual reason rather than a generic message


## Related Projects

### [cf-doh-worker](https://github.com/Ho3einWave/cf-doh-worker)

If you are looking for a **private, custom DNS-over-HTTPS (DoH) endpoint** to use with **Better DNS Jumper**'s DoH feature, check out the `cf-doh-worker` repository.

This project is a very minimalist DoH proxy designed to run on **Cloudflare Workers**. It allows you to:
* Quickly deploy your own private, highly-available DoH server.
* Use a DoH endpoint under your own domain to potentially bypass restrictions on known public DoH providers.

You can then configure the URL of your deployed Cloudflare Worker as a custom DoH server within the **Better DNS Jumper** application.


### Build from Source

```bash
git clone https://github.com/Ho3einWave/better-dns-jumper.git
cd better-dns-jumper
npm install    # or bun install
npm run tauri dev
npm run tauri build
```

On Linux you also need the Tauri system dependencies:

```bash
# Debian / Ubuntu
sudo apt install libwebkit2gtk-4.1-dev libgtk-3-dev libsoup-3.0-dev \
                 librsvg2-dev patchelf build-essential

# Fedora
sudo dnf install webkit2gtk4.1-devel gtk3-devel libsoup3-devel librsvg2-devel patchelf

# Arch
sudo pacman -S webkit2gtk-4.1 gtk3 libsoup3 librsvg patchelf
```

The Windows backend cannot be compiled on a Linux machine — `aws-lc-sys` builds C with
the host toolchain and fails long before reaching it. `scripts/wincheck.sh` typechecks
`src-tauri/src/platform/windows/` against `x86_64-pc-windows-msvc` in isolation instead,
which catches the mistakes that matter without a Windows box.

## Usage

1. Launch the app. Windows prompts for administrator rights on launch; Linux prompts the
   first time you change something.
2. Select a network interface (or use Auto)
3. Choose a protocol tab: **DNS**, **DoH**, **DoT**, **DoQ**, or **DoH3**
4. Pick a server
5. Toggle **Activate** to apply
6. Optional tools: clear cache, reset DNS, test server latency

If something goes wrong, open **Application Logs** in the sidebar — it shows the same
content as the log file, and the "Open Folder" button takes you straight to it. Attaching
that file to a bug report is the single most useful thing you can do.

On Linux the first line of the log records which DNS backend was detected, which is the
first thing to check if a change does not take effect.

## Technical Overview

* **Frontend**: React + TypeScript + Tailwind + HeroUI
* **Backend**: Rust (Tauri 2)
* **DNS Engine**: Hickory DNS (supports HTTPS, TLS, QUIC, and H3 resolvers)
* **Windows integration**: Win32 IP Helper and SetupAPI, with WMI only as a fallback on
  Windows 10 builds older than 1903
* **Linux integration**: `/sys/class/net`, `getifaddrs` and netlink for interfaces;
  systemd-resolved, NetworkManager, resolvconf or `/etc/resolv.conf` for DNS; a
  `pkexec`-launched helper for privileged operations, which passes the proxy's port 53
  sockets back over `SCM_RIGHTS` so the GUI itself never runs as root
* **Packaging**: NSIS and MSI on Windows; `.deb` and `.rpm` on Linux, each carrying the
  privileged helper and the polkit policy
* **Proxy Mode**: Runs a local DNS proxy on `127.0.0.2:53` and `[::1]:53`, UDP and TCP,
  forwarding queries to the selected encrypted DNS server (DoH/DoT/DoQ/DoH3)
* **Logs**: `%TEMP%\better-dns-jumper\better-dns-jumper.log` on Windows,
  `/tmp/better-dns-jumper/better-dns-jumper.log` on Linux. 5 MB per file, 3 kept

Project structure:

```
src/                              # React frontend
src-tauri/src/platform/           # OS-specific code, behind one API
src-tauri/src/platform/windows/   # Win32 IP Helper, SetupAPI, WMI fallback
src-tauri/src/platform/linux/     # sysfs, netlink, resolver backends, privileged helper
src-tauri/src/helper.rs           # the Linux privileged helper binary
packaging/linux/                  # polkit policy
```

## Roadmap

- [x] Improved error handling
- [ ] Add support for GoodbyeDPI or zapret or dpibreak
- [x] Clean exit & automatic DNS restore
- [x] Better logs & in-app log viewer
- [x] DNS-over-TLS / DNS-over-QUIC / DoH3
- [x] DNS rules for blocking/redirecting traffic
- [x] Server latency testing across all protocols
- [x] Reduce WMI usage
- [x] Linux support
- [ ] CLI support
- [ ] Multi-language support
- [ ] Syncable DNS profiles
- [ ] macOS support

## Contributing

PRs are welcome. For major changes, open an issue first.

## License

GPLv3 — see `LICENSE`.
