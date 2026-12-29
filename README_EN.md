<div align="center">
  <img src="assets/netpulse.svg" alt="NetPulse Logo" width="84" height="84" />
  <h1>NetPulse</h1>
  <p>Lightweight native Windows per-process network monitor, route inspector, traffic analyzer, and bandwidth limiter</p>
  <p>
    <a href="README.md">简体中文</a> · <strong>English</strong>
  </p>
  <p>
    <a href="https://github.com/lee-lipeng/NetPulse/releases"><img alt="Release" src="https://img.shields.io/github/v/release/lee-lipeng/NetPulse?style=flat-square&color=0D9488" /></a>
    <img alt="Platform" src="https://img.shields.io/badge/platform-Windows%2010%2F11%20x64-111111?style=flat-square" />
    <img alt="Language" src="https://img.shields.io/badge/rust-Edition%202024-555555?style=flat-square" />
    <img alt="License" src="https://img.shields.io/badge/license-MIT-555555?style=flat-square" />
  </p>
</div>

---

Built with **Rust + egui (WGPU) + WinDivert 2.2 + SQLite**, NetPulse delivers native per-app network visibility, route/proxy attribution, and packet-level traffic shaping on Windows without Electron or WebView overhead.

## Screenshots

### 1. Real-Time Process Monitor (Light Mode)
Live global download/upload throughput, active physical NIC link speed, system proxy status, and a 60-second smooth waveform on top. Each row shows the app's **Route & NIC** (Direct / Proxy / TUN / LAN), live speeds, session usage, and active rate-limit/block policies, with instant search and adapter filtering.

![Real-Time Process Monitor](assets/screenshots/monitor-light.png)

### 2. Connection Inspector & Live Diagnostics
Expanding the bottom drawer reveals per-app offline digital signature verification, executable path, mini sparkline, route traffic split, and quota progress on the left, paired with a live TCP/UDP connection table on the right featuring resolved domains (SNI / HTTP / SOCKS5 / DNS / ETW), kernel TCP EStats RTT latency, and one-click TCP disconnect.

![Connection Inspector](assets/screenshots/connections-light.png)

### 3. Historical Traffic Analytics
Transactional SQLite storage powers **Last Hour**, **Today**, **Last 7 Days**, **Last 30 Days**, and **All Time** views with a 4-column KPI overview, dual-color stacked bar chart, and per-app bandwidth ranking.

![Historical Traffic Analytics](assets/screenshots/history-light.png)

### 4. Dark Theme & Per-App Bandwidth / Quota Control
Dark mode paired with the per-app rule dialog for configuring independent download/upload caps (with quick presets), instant network blocking, and periodic byte quotas (Alert / Auto-Throttle / Auto-Block).

![Dark Mode and Rule Configuration](assets/screenshots/monitor-dark.png)

## Download & Install

Grab the latest release from [GitHub Releases](https://github.com/lee-lipeng/NetPulse/releases):

- **Windows Installer (Recommended)**: `NetPulse-vX.Y.Z-win64-setup.exe` (installs to `Program Files\NetPulse` with Start Menu shortcuts, clean uninstaller, and seamless in-app updates).
- **Portable Archive**: `NetPulse-vX.Y.Z-win64-portable.zip` (extract and keep `netpulse.exe`, `WinDivert.dll`, and `WinDivert64.sys` in the same folder).

## Key Features

- **Per-Process Monitoring & Route Attribution**
  - Classifies physical NICs (Wi-Fi / Ethernet / Cellular), TUN/VPN adapters, and virtual switches while deduplicating TUN and loopback traffic from global physical throughput totals.
  - Distinguishes **Direct / TUN / Local Proxy / LAN / Multicast / Loopback** traffic, identifies system proxies and local proxy cores, and supports app grouping and pinned monitoring.
- **Domain Resolution & Connection Diagnostics**
  - Resolves destination domains via zero-copy first-packet inspection (TLS SNI, HTTP `Host`/`CONNECT`, SOCKS5), DNS response parsing, and real-time Windows `DNS-Client` ETW events (DoH compatible).
  - Samples kernel TCP EStats RTT and retransmission rates on demand when the connection drawer is open, with one-click TCP connection termination (`SetTcpEntry` + bidirectional WinDivert RST).
  - Splits `svchost.exe` by hosted Windows services, displays process command lines, and verifies Authenticode / Windows catalog digital signatures offline.
- **Per-Application Bandwidth Control & Quotas**
  - Token-bucket and queued packet pacing for separate download/upload limits, footer quick-limit presets, and one-click block/unblock with confirmation.
  - Session / Daily / Weekly / Monthly traffic quotas persisted by `.exe` path and restored automatically across restarts.
- **Native Desktop Experience & Auto-Updates**
  - Light & Dark themes, live English / Simplified Chinese switching, Win11 native rounded borderless window, system tray integration, and elevated Task Scheduler autostart.
  - Built-in GitHub Releases update checker and one-click installer downloader (respects Windows system proxy); configurable or manual-only under Settings.
  - Automatically falls back to **Read-Only Degraded Mode** when started without Administrator privileges, with one-click UAC elevation in the top banner.

## Build from Source

- **OS**: Windows 10 / 11 (x64)
- **Toolchain**: Rust 1.88+ (Edition 2024, `x86_64-pc-windows-msvc`)
- **WinDivert**: Vendored in `vendor/windivert/WinDivert-2.2.2-A/x64` and configured automatically via `.cargo/config.toml`

```powershell
# Lint with zero warnings
cargo clippy --all-targets -- -D warnings

# Run unit tests (no Administrator privilege required)
cargo test

# Run in development mode (starts in read-only degraded mode unless elevated)
cargo run

# Build release binary (embeds UAC manifest + app icon and stages WinDivert runtime)
cargo build --release
```

Keep `netpulse.exe`, `WinDivert.dll`, and `WinDivert64.sys` in the same directory when distributing `target/release/`.

## Security, Privacy & Anti-Cheat Notes

1. **Privileges**: Packet capture, bandwidth shaping, and TCP RST termination rely on the signed `WinDivert64.sys` kernel driver and require Administrator privileges. Without elevation, NetPulse degrades gracefully to read-only socket/adapter monitoring and history inspection.
2. **Privacy**: All history, rules, and preferences stay strictly local in `%APPDATA%\NetPulse\netpulse.db` with zero telemetry. Outbound requests occur only when checking GitHub Releases for updates (can be disabled in Settings).
3. **Kernel Anti-Cheat**: Before launching games protected by kernel-level anti-cheat (e.g., Riot Vanguard, EAC, BattlEye), exit NetPulse completely from the system tray so the WinDivert filter driver unloads cleanly.

## License & Third-Party Notice

- **NetPulse** source code is licensed under the [MIT License](LICENSE).
- This project dynamically links and bundles **WinDivert 2.2.2-A** (`vendor/windivert/WinDivert-2.2.2-A`), which is dual-licensed under the **GNU LGPLv3 / GPLv2**. See [vendor/windivert/WinDivert-2.2.2-A/LICENSE](vendor/windivert/WinDivert-2.2.2-A/LICENSE) for full terms.
