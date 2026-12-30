//! 中英双语完整翻译表。

use super::strings;

strings! {
    // 顶部导航与全局操作
    AppName => EnUs: "NetPulse", ZhCn: "NetPulse";
    NavMonitor => EnUs: "Live Monitor", ZhCn: "实时监控";
    NavHistory => EnUs: "History", ZhCn: "历史统计";
    SaveRuleFailed => EnUs: "Could not save the rule. The previous rule is still active.", ZhCn: "规则保存失败，已保留原有管控状态。";
    SaveSettingsFailed => EnUs: "Could not save preferences. Changes may be lost on exit.", ZhCn: "偏好设置保存失败，退出后可能丢失本次修改。";
    FlushFailed => EnUs: "Traffic is pending. NetPulse will retry before exit.", ZhCn: "流量暂未写入，程序将在运行期间和退出前重试。";
    QueryHistoryFailed => EnUs: "Could not refresh traffic history.", ZhCn: "历史流量查询失败，请重试。";
    ClearHistoryFailed => EnUs: "Could not clear traffic history. The records were preserved.", ZhCn: "清空历史失败，原有记录已保留。";
    QuotaRefreshFailed => EnUs: "Could not refresh quota usage. Retrying.", ZhCn: "配额用量更新失败，正在重试。";
    BackendStopped => EnUs: "Monitoring stopped unexpectedly. Restart NetPulse.", ZhCn: "监控后台异常停止，请重启 NetPulse。";
    DriverStopped => EnUs: "Packet capture stopped. Restart NetPulse to resume monitoring and shaping.", ZhCn: "驱动接收已停止，请重启 NetPulse 恢复监控和限速。";
    StatusSessionTotal => EnUs: "Session", ZhCn: "本次累计";
    HeroDownload => EnUs: "Download", ZhCn: "下载";
    HeroUpload => EnUs: "Upload", ZhCn: "上传";
    HeroIdleChart => EnUs: "60s live throughput · idle", ZhCn: "近 60 秒物理吞吐 · 暂无活跃流量";
    BtnPause => EnUs: "Pause", ZhCn: "暂停";
    BtnResume => EnUs: "Resume", ZhCn: "恢复";
    BtnResetSession => EnUs: "Reset", ZhCn: "清零";
    BtnSettings => EnUs: "Settings", ZhCn: "设置";
    BtnThemeDark => EnUs: "Dark", ZhCn: "深色";
    BtnThemeLight => EnUs: "Light", ZhCn: "浅色";
    LangAuto => EnUs: "Auto", ZhCn: "跟随系统";
    TooltipPause => EnUs: "Pause monitoring & traffic control — all network traffic passes through without speed limits or blocking.", ZhCn: "暂停监控与管控：暂不统计实时流量，所有限速与断网规则临时失效并直通放行。";
    TooltipResume => EnUs: "Resume live traffic monitoring and apply configured speed limits / blocking rules.", ZhCn: "恢复实时流量监控，并重新启用已配置的限速、配额与断网规则。";
    TooltipResetSession => EnUs: "Reset current session byte counters to zero (saved history and traffic rules remain intact).", ZhCn: "清零本次打开软件以来的实时累计开销（不会删除历史统计与限速规则）。";
    TooltipSettings => EnUs: "Open preferences (autostart, tray, theme, language & updates)", ZhCn: "打开设置（开机自启、托盘、主题、语言与版本更新）";
    TooltipDriverRunning => EnUs: "WinDivert capture & traffic shaping active", ZhCn: "WinDivert 驱动运行中（实时监控与限速已就绪）";
    TooltipDriverDegraded => EnUs: "Read-only degraded mode (requires Administrator)", ZhCn: "只读降级模式（需管理员权限以启用抓包与限速）";
    TooltipDriverPaused => EnUs: "Monitoring & shaping paused", ZhCn: "监控与限速已暂停";
    TooltipColResize => EnUs: "Drag to resize column · Double-click to reset widths", ZhCn: "左右拖动调节列宽 · 双击恢复默认列宽";

    // 设置中心弹窗
    SettingsTitle => EnUs: "Preferences", ZhCn: "应用设置";
    SettingsSubtitle => EnUs: "Startup, tray behavior, appearance & updates", ZhCn: "管理开机自启、托盘行为、外观语言与版本更新";
    SettingsSecGeneral => EnUs: "Startup & System", ZhCn: "启动与系统行为";
    SettingAutoStart => EnUs: "Launch at Windows startup", ZhCn: "开机自动启动";
    SettingAutoStartDesc => EnUs: "Starts elevated via Task Scheduler without UAC prompts", ZhCn: "通过任务计划以管理员权限静默自启，无需每次确认 UAC";
    SettingStartMinimized => EnUs: "Start minimized to tray on startup", ZhCn: "开机自启时静默最小化到托盘";
    SettingStartMinimizedDesc => EnUs: "Keep monitoring in background without popping up the window", ZhCn: "开机后在系统托盘后台静默监控，不打扰桌面";
    SettingCloseToTray => EnUs: "Minimize to tray on close", ZhCn: "关闭窗口时最小化到托盘";
    SettingCloseToTrayDesc => EnUs: "Clicking × keeps monitoring active in the notification area", ZhCn: "点击右上角 × 时驻留托盘继续监控，右键托盘可彻底退出";
    SettingMinToTray => EnUs: "Hide to tray when minimized", ZhCn: "最小化窗口时隐藏到托盘";
    SettingMinToTrayDesc => EnUs: "Remove taskbar button when minimized", ZhCn: "最小化后从任务栏收起至右下角托盘图标";
    SettingShowUnattributed => EnUs: "Show unattributed traffic", ZhCn: "显示未归属底层流量";
    SettingShowUnattributedDesc => EnUs: "Include ICMP, multicast, or late TCP packets not tied to a process", ZhCn: "在列表中显示无法归属到具体进程的少量系统底层包";
    SettingsSecAppearance => EnUs: "Appearance & Language", ZhCn: "外观与语言";
    SettingThemeLabel => EnUs: "Theme", ZhCn: "界面主题";
    SettingLangLabel => EnUs: "Language", ZhCn: "显示语言";
    SettingsSecUpdates => EnUs: "Version & Updates", ZhCn: "版本与自动更新";
    SettingAutoUpdate => EnUs: "Check for updates automatically", ZhCn: "启动时自动检查更新";
    SettingAutoUpdateDesc => EnUs: "Check GitHub Releases automatically on startup", ZhCn: "启动时自动检查 GitHub Releases 新版本";
    SettingVersionInfo => EnUs: "NetPulse v{ver}  ·  WinDivert {driver}", ZhCn: "当前版本 NetPulse v{ver}  ·  WinDivert {driver} 驱动";
    BtnCheckUpdate => EnUs: "Check for Updates", ZhCn: "检查更新";
    BtnRetry => EnUs: "Retry", ZhCn: "重试";
    BtnUpdateNow => EnUs: "Download & Install", ZhCn: "下载并安装";
    BtnInstallUpdate => EnUs: "Install Now", ZhCn: "立即安装";
    BtnOpenRelease => EnUs: "Release Page", ZhCn: "发布页";
    UpdateChecking => EnUs: "Checking for updates...", ZhCn: "正在检查新版本…";
    UpdateUpToDate => EnUs: "Up to date", ZhCn: "已是最新版本";
    UpdateAvailableBanner => EnUs: "New version {tag} is available", ZhCn: "发现新版本 {tag}";
    UpdateDownloading => EnUs: "Downloading {tag}... {progress}", ZhCn: "正在下载 {tag}… {progress}";
    UpdateReady => EnUs: "{tag} is ready to install", ZhCn: "{tag} 已下载就绪";
    UpdateCheckFailed => EnUs: "Update check failed: {err}", ZhCn: "检查更新失败：{err}";
    BtnDone => EnUs: "Done", ZhCn: "完成";

    // 一键断网二次确认弹窗
    BlockConfirmTitle => EnUs: "Block \"{name}\"?", ZhCn: "断开「{name}」联网？";
    BlockConfirmImpactBlock => EnUs: "Immediately drops all downloads and uploads for this app — it will be unable to access the network.", ZhCn: "立即阻断该程序的全部联网操作，所有上传与下载连接都会被拦截。";
    BlockConfirmImpactRestore => EnUs: "Only affects this app. Click Unblock in the list at any time to restore access.", ZhCn: "仅针对当前程序生效，随时可在列表点击「恢复」一键解除断网。";
    BtnConfirmBlock => EnUs: "Block Now", ZhCn: "确认断网";
    ModalEscHint => EnUs: "Close", ZhCn: "取消";
    TooltipPin => EnUs: "Pin to top (keeps position fixed)", ZhCn: "置顶固定（不随实时排序跳动）";
    TooltipUnpin => EnUs: "Unpin from top", ZhCn: "取消置顶";
    PinnedSectionLabel => EnUs: "Pinned ({count})", ZhCn: "已置顶监控 ({count})";
    UnattributedTooltip => EnUs: "Low-level network packets that cannot be linked to a user process (ICMP, multicast, WSL/Hyper-V bridge, or late TCP close packets). Not controllable for safety.", ZhCn: "无法归属到具体用户进程的少量底层网络包（如 ICMP/Ping、局域网多播、WSL/虚拟机网桥或进程刚退出时的 TCP 尾包）。为防误伤系统网络，不支持限速或断网。";

    // 权限/降级横幅
    DegradedTitle => EnUs: "Read-only mode", ZhCn: "只读降级模式";
    DegradedElevationHint => EnUs: "WinDivert capture & speed limiting require Administrator privileges.", ZhCn: "尚未以管理员权限加载 WinDivert 驱动，实时流量计量与限速暂未启用。";
    BtnRelaunchAdmin => EnUs: "Restart as Admin", ZhCn: "以管理员身份重启";
    PausedBanner => EnUs: "Monitoring paused — All traffic passes through without shaping.", ZhCn: "监控已暂停 — 当前所有流量均直通放行，不执行限速。";

    // 实时监控工具栏与筛选
    SearchPlaceholder => EnUs: "Search app, domain, or service...", ZhCn: "搜索程序、域名或服务...";
    FilterAll => EnUs: "All", ZhCn: "全部";
    FilterActive => EnUs: "Active", ZhCn: "活跃";
    FilterProxy => EnUs: "Proxy", ZhCn: "走代理";
    FilterControlled => EnUs: "Controlled", ZhCn: "已管控";
    GroupAppsToggle => EnUs: "Group by App", ZhCn: "按应用分组";
    HideLoopbackToggle => EnUs: "Hide loopback", ZhCn: "隐藏本机回环";
    HideMulticastToggle => EnUs: "Hide multicast", ZhCn: "隐藏多播";
    AdapterFilterAll => EnUs: "All NICs", ZhCn: "全部网卡";
    AdapterFilterPhysical => EnUs: "Physical NICs", ZhCn: "仅物理网卡";
    AdapterKindWifi => EnUs: "Wi-Fi", ZhCn: "Wi-Fi";
    AdapterKindEth => EnUs: "Ethernet", ZhCn: "以太网";
    AdapterKindCell => EnUs: "Cellular", ZhCn: "蜂窝";
    AdapterKindTun => EnUs: "TUN/VPN", ZhCn: "TUN/VPN";
    AdapterKindVirt => EnUs: "Virtual", ZhCn: "虚拟";
    RouteDirect => EnUs: "Direct", ZhCn: "直连";
    RouteTun => EnUs: "TUN", ZhCn: "TUN";
    RouteLocalProxy => EnUs: "Proxy", ZhCn: "代理";
    RouteLan => EnUs: "LAN", ZhCn: "局域网";
    RouteMulticast => EnUs: "Mcast", ZhCn: "多播";
    RouteLoopback => EnUs: "Local", ZhCn: "回环";
    HeaderAdaptersTitle => EnUs: "Active Interfaces (Global total counts physical NICs only)", ZhCn: "网卡实时吞吐（顶栏总速率已按物理网卡去重）";
    HeaderMeteredBadge => EnUs: "Metered", ZhCn: "计费网络";
    HeaderSystemProxy => EnUs: "System Proxy: {addr}", ZhCn: "系统代理: {addr}";
    HeaderTunActive => EnUs: "TUN/VPN tunnel active", ZhCn: "TUN / VPN 虚拟网卡运行中";
    HeaderNicErrors => EnUs: "Errors {err} · Discards {disc}", ZhCn: "错包 {err} · 丢包 {disc}";
    ProcessCountSummary => EnUs: "{shown} / {total} apps", ZhCn: "{shown} / {total} 项";
    ChildPidLabel => EnUs: "PID {pid} · {conns} conns", ZhCn: "进程 PID {pid} · {conns} 连接";
    SubAppsSummary => EnUs: "{count} procs", ZhCn: "{count} 进程";
    FooterNoRemote => EnUs: "No active external connections", ZhCn: "暂无外部活跃连接";
    FooterRemotePrefix => EnUs: "Active:", ZhCn: "外联:";
    BtnShowConnections => EnUs: "Connections ({count})", ZhCn: "连接明细 ({count})";
    BtnHideConnections => EnUs: "Hide", ZhCn: "收起";
    QuickLimitUnlimited => EnUs: "∞", ZhCn: "不限";

    // 实时进程列表表头与状态
    ColApp => EnUs: "Application", ZhCn: "应用程序";
    ColRouteNic => EnUs: "Route / NIC", ZhCn: "出口与路由";
    ColDownSpeed => EnUs: "↓ Download", ZhCn: "↓ 下载";
    ColUpSpeed => EnUs: "↑ Upload", ZhCn: "↑ 上传";
    ColSessionUsage => EnUs: "Session", ZhCn: "本次开销";
    ColConnections => EnUs: "Conns", ZhCn: "连接";
    ColStatus => EnUs: "Policy", ZhCn: "管控状态";
    ColActions => EnUs: "Actions", ZhCn: "操作";
    StatusUnlimited => EnUs: "—", ZhCn: "—";
    StatusBlocked => EnUs: "Blocked", ZhCn: "已断网";
    StatusQuotaAlert => EnUs: "Quota Hit", ZhCn: "已达阈值";
    StatusQuotaBlocked => EnUs: "Quota Blocked", ZhCn: "超额断网";
    StatusQuotaThrottled => EnUs: "Quota Limited", ZhCn: "超额限速";
    StatusRulePaused => EnUs: "Paused: {summary}", ZhCn: "已停用: {summary}";
    BtnLimit => EnUs: "Limit", ZhCn: "限速";
    BtnBlock => EnUs: "Block", ZhCn: "断网";
    BtnUnblock => EnUs: "Unblock", ZhCn: "恢复";
    EmptyProcessList => EnUs: "No matching network activity yet.", ZhCn: "暂无符合条件的联网程序";
    SyntheticSystem => EnUs: "System (Kernel)", ZhCn: "System (系统内核)";
    SyntheticUnknown => EnUs: "Unattributed Traffic", ZhCn: "未归属流量";

    // 底部选中进程详情与连接明细
    DetailNoSelection => EnUs: "Select an application above to inspect live connections and configure limits.", ZhCn: "点击上方任意程序，查看实时连接明细或配置限速与流量阈值。";
    DetailActiveConns => EnUs: "Active Connections ({count})", ZhCn: "活跃连接 ({count})";
    DetailConfigureRule => EnUs: "Edit Limit & Quota", ZhCn: "配置限速与阈值";
    DetailClearRule => EnUs: "Clear Policy", ZhCn: "清除规则";
    DetailOpenFolder => EnUs: "Open Folder", ZhCn: "打开目录";
    ConnColProto => EnUs: "Proto", ZhCn: "协议";
    ConnColRoute => EnUs: "Route / NIC", ZhCn: "路由 / 网卡";
    ConnColRemote => EnUs: "Remote / Domain", ZhCn: "远端 / 域名";
    ConnColLatency => EnUs: "RTT", ZhCn: "延迟";
    ConnColDownRate => EnUs: "↓ Down", ZhCn: "↓ 下载";
    ConnColUpRate => EnUs: "↑ Up", ZhCn: "↑ 上传";
    ConnColTotal => EnUs: "Total", ZhCn: "累计";
    ConnColAction => EnUs: "Act", ZhCn: "操作";
    TooltipKillConn => EnUs: "Force close this TCP connection (RST)", ZhCn: "强制断开此条 TCP 连接（双向 RST）";
    MenuCopyRemote => EnUs: "Copy remote address", ZhCn: "复制远端地址";
    MenuKillConn => EnUs: "Force disconnect (TCP RST)", ZhCn: "强制断开此连接";
    SigSigned => EnUs: "Signed · {signer}", ZhCn: "已签名 · {signer}";
    SigUnsigned => EnUs: "Unsigned", ZhCn: "未签名";
    DetailServicesLabel => EnUs: "Services: {list}", ZhCn: "承载服务: {list}";
    DetailCmdlineLabel => EnUs: "Cmd: {cmd}", ZhCn: "命令行: {cmd}";
    ConnTooltipLocal => EnUs: "Local: {addr}", ZhCn: "本地端点: {addr}";
    ConnTooltipRemoteIp => EnUs: "Remote IP: {addr}", ZhCn: "远端地址: {addr}";
    ConnTooltipDomain => EnUs: "Domain: {domain}", ZhCn: "解析域名: {domain}";
    ConnTooltipAdapter => EnUs: "Adapter: {name}", ZhCn: "归属网卡: {name}";
    ConnTooltipProxyPeer => EnUs: "Proxy Peer: {peer}", ZhCn: "代理进程: {peer}";
    ConnTooltipService => EnUs: "Service: {svc}", ZhCn: "系统服务: {svc}";
    ConnTooltipRtt => EnUs: "RTT: {rtt} ms (min {min} ms)", ZhCn: "平滑延迟: {rtt} ms（最低 {min} ms）";
    ConnTooltipRetrans => EnUs: "Retransmits: {pkts} pkts ({pct}%)", ZhCn: "重传分段: {pkts} 包（{pct}%）";
    ConnEmpty => EnUs: "No active connections for this app.", ZhCn: "该程序当前无活跃网络连接";

    // 限速与流量阈值配置弹窗
    RuleModalSubtitle => EnUs: "Traffic Control Policy", ZhCn: "单程序流量管控策略";
    RuleEnableSwitch => EnUs: "Enable policy", ZhCn: "启用管控规则";
    RuleEnableDesc => EnUs: "Turn off to pause limits without deleting settings", ZhCn: "关闭后保留配置但暂不执行限速或配额";
    RuleBlockAll => EnUs: "Kill switch (block all traffic)", ZhCn: "一键断网";
    RuleBlockDesc => EnUs: "Immediately drop all download and upload packets", ZhCn: "立即阻断该程序的全部上传与下载流量";
    RuleSpeedSection => EnUs: "Bandwidth Limits", ZhCn: "独立速率限制";
    RuleDownLimit => EnUs: "Download Limit", ZhCn: "下载限速";
    RuleUpLimit => EnUs: "Upload Limit", ZhCn: "上传限速";
    RuleUnlimitedHint => EnUs: "Leave empty for unlimited; 0 blocks direction", ZhCn: "留空表示不限速，填 0 表示阻断该方向";
    RuleQuotaSection => EnUs: "Data Quota Threshold", ZhCn: "流量阈值配额";
    RuleQuotaEnable => EnUs: "Enable traffic threshold", ZhCn: "启用流量阈值控制";
    RuleQuotaPeriod => EnUs: "Period", ZhCn: "统计周期";
    RuleQuotaLimit => EnUs: "Threshold", ZhCn: "阈值上限";
    RuleQuotaAction => EnUs: "When Exceeded", ZhCn: "超额后动作";
    RuleQuotaActionAlert => EnUs: "Alert Only", ZhCn: "仅界面告警";
    RuleQuotaActionThrottle => EnUs: "Auto Throttle", ZhCn: "自动限速";
    RuleQuotaActionBlock => EnUs: "Auto Block", ZhCn: "自动断网";
    RuleQuotaThrottleDown => EnUs: "Fallback Down", ZhCn: "超额下载上限";
    RuleQuotaThrottleUp => EnUs: "Fallback Up", ZhCn: "超额上传上限";
    PeriodSession => EnUs: "Current Session", ZhCn: "本次运行";
    PeriodDaily => EnUs: "Today", ZhCn: "今日";
    PeriodWeekly => EnUs: "Last 7 Days", ZhCn: "近 7 天";
    PeriodMonthly => EnUs: "Last 30 Days", ZhCn: "近 30 天";
    RuleInvalidNumber => EnUs: "Use non-negative rates and a positive quota. Throttling requires at least one rate.", ZhCn: "速率须为非负数，配额须大于零。超额降速至少填写一个方向。";
    BtnSave => EnUs: "Save", ZhCn: "保存生效";
    BtnCancel => EnUs: "Cancel", ZhCn: "取消";
    BtnRemoveRule => EnUs: "Reset All", ZhCn: "移除规则";

    // 历史统计分析页面
    RangeLastHour => EnUs: "Last 1 Hour", ZhCn: "近 1 小时";
    RangeToday => EnUs: "Today (24h)", ZhCn: "今日 (24h)";
    RangeLast7Days => EnUs: "Last 7 Days", ZhCn: "近 7 天";
    RangeLast30Days => EnUs: "Last 30 Days", ZhCn: "近 30 天";
    RangeAllTime => EnUs: "All Time", ZhCn: "全部历史";
    HistoryKpiTotal => EnUs: "Total Traffic", ZhCn: "周期总流量";
    HistoryKpiDown => EnUs: "Total Download", ZhCn: "总下载量";
    HistoryKpiUp => EnUs: "Total Upload", ZhCn: "总上传量";
    HistoryKpiTopApp => EnUs: "Top Consumer", ZhCn: "流量消耗第一";
    HistoryKpiAppsCount => EnUs: "{count} apps tracked", ZhCn: "共记录 {count} 个程序";
    HistoryKpiShareOfTotal => EnUs: "{pct}% of total", ZhCn: "占总流量 {pct}%";
    HistoryChartTitle => EnUs: "Traffic Distribution", ZhCn: "时间分布趋势";
    HistoryChartTotalLabel => EnUs: "Total", ZhCn: "总计";
    HistoryRankTitle => EnUs: "Application Ranking", ZhCn: "程序流量排行";
    HistoryColTotal => EnUs: "Total", ZhCn: "总流量";
    HistoryColDown => EnUs: "↓ Download", ZhCn: "↓ 下载";
    HistoryColUp => EnUs: "↑ Upload", ZhCn: "↑ 上传";
    HistoryColShare => EnUs: "Share", ZhCn: "流量占比";
    HistoryEmpty => EnUs: "No historical traffic recorded in this period yet.", ZhCn: "当前时间段暂无历史流量记录";
    BtnRefresh => EnUs: "Refresh", ZhCn: "刷新";
    BtnClearHistory => EnUs: "Clear History", ZhCn: "清空历史";
    ConfirmClearHistory => EnUs: "Confirm Clear?", ZhCn: "确认清空?";

    // 图表与悬浮提示
    ChartLegendDown => EnUs: "Download", ZhCn: "下载";
    ChartLegendUp => EnUs: "Upload", ZhCn: "上传";

    // 系统托盘
    TrayShow => EnUs: "Show NetPulse", ZhCn: "显示主窗口";
    TrayPause => EnUs: "Pause Monitoring", ZhCn: "暂停监控与限速";
    TrayResume => EnUs: "Resume Monitoring", ZhCn: "恢复监控与限速";
    TrayExit => EnUs: "Exit", ZhCn: "彻底退出";
    TrayTooltip => EnUs: "NetPulse  ↓ {down}  ↑ {up}", ZhCn: "NetPulse  ↓ {down}  ↑ {up}";

    // 驱动诊断文案
    DiagAccessDeniedNotAdmin => EnUs: "Administrator privileges are required to load WinDivert64.sys.", ZhCn: "需要以管理员权限运行才能加载 WinDivert64.sys 驱动。";
    DiagAccessDeniedAdmin => EnUs: "Access denied even when elevated; security software or driver policy may block WinDivert64.sys.", ZhCn: "已提权但仍被拒绝访问，可能是安全软件或系统驱动策略拦截了 WinDivert64.sys。";
    DiagDriverMissing => EnUs: "WinDivert64.sys or WinDivert.dll was not found beside the executable.", ZhCn: "程序同目录下缺少 WinDivert64.sys 或 WinDivert.dll 文件。";
    DiagDriverBlocked => EnUs: "Windows blocked WinDivert64.sys (error 1275, e.g. security software or HVCI/policy).", ZhCn: "系统拦截了 WinDivert64.sys 驱动加载（错误码 1275，常见于安全软件或内核隔离策略）。";
    DiagGenericError => EnUs: "WinDivert initialization failed: {err}", ZhCn: "WinDivert 驱动初始化失败：{err}";
}
