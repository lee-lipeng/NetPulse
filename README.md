<div align="center">
  <img src="assets/netpulse.svg" alt="NetPulse Logo" width="84" height="84" />
  <h1>NetPulse</h1>
  <p>轻量原生 Windows 进程级实时网络监控、路由诊断、历史流量分析与单程序限速工具</p>
  <p>
    <strong>简体中文</strong> · <a href="README_EN.md">English</a>
  </p>
  <p>
    <a href="https://github.com/lee-lipeng/NetPulse/releases"><img alt="Release" src="https://img.shields.io/github/v/release/lee-lipeng/NetPulse?style=flat-square&color=0D9488" /></a>
    <img alt="Platform" src="https://img.shields.io/badge/platform-Windows%2010%2F11%20x64-111111?style=flat-square" />
    <img alt="Language" src="https://img.shields.io/badge/rust-Edition%202024-555555?style=flat-square" />
    <img alt="License" src="https://img.shields.io/badge/license-MIT-555555?style=flat-square" />
  </p>
</div>

---

NetPulse 基于 **Rust + egui (WGPU) + WinDivert 2.2 + SQLite** 构建，无 Electron / WebView 运行时开销，专注于提供清晰、精准、可控的 Windows 本机网络透视与单程序带宽管理。

## 界面预览

### 1. 实时监控主界面（浅色模式）
顶部实时展示全局下载/上传速率、物理网卡速率、系统代理状态与 60 秒平滑波形；主列表清晰呈现每个程序的**出口与路由**（直连 / 代理 / TUN / 局域网）、实时上下行、本次开销与限速/断网状态，支持按关键字、活跃/代理/管控状态与指定网卡快速筛选。

![实时监控主界面](assets/screenshots/monitor-light.png)

### 2. 连接明细与实时诊断抽屉
点击右下角「连接明细」可展开选中程序的详情面板：左侧展示离线数字签名校验、程序路径、单程序微波形、按路由拆分速率与配额进度；右侧实时列出每条 TCP/UDP 连接的协议状态、路由/网卡、真实目标域名（SNI / HTTP / SOCKS5 / DNS / ETW）、内核 EStats 实时延迟（RTT）与单连接强制断开按钮。

![连接明细与实时诊断](assets/screenshots/connections-light.png)

### 3. 多维度历史流量统计
基于本地 SQLite 持久化记录，支持 **近 1 小时 / 今日 / 近 7 天 / 近 30 天 / 全部历史** 切换，通过 4 列 KPI 概览、时间轴双色堆叠柱状图与程序流量占比排行直观回溯带宽消耗。

![历史流量统计](assets/screenshots/history-light.png)

### 4. 深色主题与单程序限速 / 配额管控
支持浅色 / 深色双主题切换与单程序规则配置弹窗，可独立设置下载/上传限速上限（含快捷预设档位）、一键断网以及按周期（本次 / 今日 / 本周 / 本月）触发告警、自动降速或自动断网的流量配额保护。

![深色模式与单程序流量管控](assets/screenshots/monitor-dark.png)

## 下载安装

前往 [Releases 页面](https://github.com/lee-lipeng/NetPulse/releases) 下载对应版本：

- **Windows 安装包（推荐）**：`NetPulse-vX.Y.Z-win64-setup.exe`（自动安装至 `Program Files\NetPulse`，带开始菜单快捷方式与标准卸载支持，后续可在软件内一键检测并下载升级）。
- **绿色便携版**：`NetPulse-vX.Y.Z-win64-portable.zip`（解压后保持 `netpulse.exe`、`WinDivert.dll`、`WinDivert64.sys` 位于同一目录，直接运行即可）。

## 核心特性

- **进程级实时流量与路由画像**
  - 自动识别物理网卡（Wi-Fi / 以太网 / 蜂窝）、TUN/VPN 虚拟网卡及虚拟交换机，在全局物理吞吐汇总中自动去重，避免 TUN 或本地代理场景下的双倍计量。
  - 精准区分 **公网直连 / TUN 隧道 / 本地代理 / 局域网 / 多播 / 回环**，自动识别系统代理及常见本地代理监听内核，支持按应用自动分组与置顶固定监控。
- **真实目标域名与连接级诊断**
  - 结合零拷贝首包嗅探（TLS SNI、HTTP `Host`/`CONNECT`、SOCKS5）、DNS 响应解析与 Windows `DNS-Client` 实时 ETW 订阅（兼容 DoH），直接展示真实域名。
  - 展开连接抽屉时按需采集内核 TCP EStats 实时 RTT 与重传率，支持一键强制断开单条 TCP 连接（`SetTcpEntry` + WinDivert 双向 RST）。
  - 自动拆分 `svchost.exe` 所承载的 Windows 服务名、提取进程命令行摘要，并支持离线 Authenticode / 系统 Catalog 数字签名校验。
- **单程序流量管控与配额保护**
  - 令牌桶 + 队列整形实现单程序独立上下行限速，支持底栏一键切换常用限速档位与二次确认一键断网。
  - 支持多周期流量配额限制，所有规则按 `.exe` 路径持久化保存并在重启后自动恢复。
- **原生桌面体验与版本自动更新**
  - 浅色 / 深色双主题、简体中文 / English 实时切换、Win11 无边框圆角窗口、系统托盘常驻与高权限任务计划程序静默开机自启。
  - 内置 GitHub Releases 版本检查与安装包一键下载更新（自动兼容系统代理），可在「设置 → 版本与自动更新」中手动检测或关闭自动检查。
  - 未以管理员权限运行时自动进入**只读降级模式**（仍可查看网卡、Socket 归属与历史统计），并在顶部提供一键 UAC 提权重启入口。

## 从源码构建

- **系统环境**：Windows 10 / 11 (x64)
- **编译工具链**：Rust 1.88+（Edition 2024，`x86_64-pc-windows-msvc`）
- **驱动依赖**：仓库已内置官方签名的 `vendor/windivert/WinDivert-2.2.2-A/x64`（通过 `.cargo/config.toml` 自动配置，无需手动设置环境变量）

```powershell
# 静态检查（零告警标准）
cargo clippy --all-targets -- -D warnings

# 运行全部单元测试（无需管理员权限）
cargo test

# 开发模式启动（未提权时默认进入只读降级模式，可在顶部一键提权重启）
cargo run

# 编译 Release 版本（自动嵌入管理员提权清单、应用图标并复制 WinDivert 运行时）
cargo build --release
```

发布产物位于 `target/release/`，分发时需保持 `netpulse.exe`、`WinDivert.dll`、`WinDivert64.sys` 位于同一目录。

## 安全与使用须知

1. **管理员权限与驱动**：实时抓包、带宽整形与单连接 RST 依赖微软交叉签名的官方 `WinDivert64.sys` 驱动，需以管理员权限加载；不授权限仍可在只读降级模式下使用基础连接浏览与历史查询。
2. **数据隐私**：所有历史流量统计、规则与配置均仅保存在本机 `%APPDATA%\NetPulse\netpulse.db`，不收集或上报任何遥测数据；仅在启用「启动时自动检查更新」或手动点击「检查更新」时访问 GitHub Releases 检查版本号。
3. **内核反作弊兼容**：游玩包含内核级反作弊（如 Riot Vanguard、Easy Anti-Cheat、BattlEye 等）的游戏前，建议先从系统托盘彻底退出 NetPulse，以卸载 WinDivert 过滤驱动，避免潜在误报冲突。

## 开源许可与第三方声明

- **NetPulse** 本体源代码采用 [MIT License](LICENSE) 开源许可。
- 本项目动态链接并随构建产物附带 **WinDivert 2.2.2-A**（`vendor/windivert/WinDivert-2.2.2-A`），WinDivert 采用 **GNU LGPLv3 / GPLv2** 双重许可，完整许可证文本保留于 [vendor/windivert/WinDivert-2.2.2-A/LICENSE](vendor/windivert/WinDivert-2.2.2-A/LICENSE)。
