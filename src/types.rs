//! 前后端共享的数据模型与通信契约。

use std::collections::HashMap;
use std::net::SocketAddr;

use serde::{Deserialize, Serialize};

/// 进程级实时波形保留的采样秒数。
pub const PROCESS_HISTORY_LEN: usize = 60;
/// 全局顶部波形默认保留的采样秒数。
pub const GLOBAL_HISTORY_LEN: usize = 60;

/// 后端捕获运行模式。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CaptureMode {
    /// WinDivert 完整驱动模式（支持精确抓包、双向限速、一键断网与配额执行）。
    FullDriver,
    /// 只读降级模式（未提权或驱动加载失败，仅提供 Socket 连接查看与历史分析）。
    Degraded { reason: String },
}

/// 流量配额统计周期。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum QuotaPeriod {
    /// 本次启动工具以来的累计流量。
    #[default]
    Session,
    /// 今日（本地自然日 00:00 起）。
    Daily,
    /// 近 7 天（含今日）。
    Weekly,
    /// 近 30 天（含今日）。
    Monthly,
}

impl QuotaPeriod {
    pub const ALL: [QuotaPeriod; 4] = [
        QuotaPeriod::Session,
        QuotaPeriod::Daily,
        QuotaPeriod::Weekly,
        QuotaPeriod::Monthly,
    ];

    /// 历史配额按包含今天的本地自然日滚动，本次会话不回读历史。
    pub fn start_date(self, today: chrono::NaiveDate) -> Option<chrono::NaiveDate> {
        let days = match self {
            Self::Session => return None,
            Self::Daily => 1,
            Self::Weekly => 7,
            Self::Monthly => 30,
        };
        Some(today - chrono::Duration::days(days - 1))
    }
}

/// 达到流量阈值后的执行动作。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum QuotaAction {
    /// 仅在界面提示预警，不干预网络。
    #[default]
    AlertOnly,
    /// 自动限速到指定的下载/上传上限（字节/秒）。
    Throttle {
        down_limit: Option<u64>,
        up_limit: Option<u64>,
    },
    /// 自动阻断全部联网。
    Block,
}

/// 单个程序的流量阈值配置。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuotaConfig {
    pub enabled: bool,
    pub period: QuotaPeriod,
    /// 触发阈值（上传 + 下载总字节数）。
    pub limit_bytes: u64,
    pub action: QuotaAction,
}

impl Default for QuotaConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            period: QuotaPeriod::Daily,
            limit_bytes: 1024 * 1024 * 1024, // 默认 1 GB
            action: QuotaAction::AlertOnly,
        }
    }
}

/// 单个程序的网络控制规则（按小写 exe_path 持久化）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppRule {
    /// 小写完整可执行文件路径，作为唯一键。
    pub exe_path: String,
    /// 下载速度上限（字节/秒），None 表示不限速，Some(0) 表示阻断下载。
    pub down_limit: Option<u64>,
    /// 上传速度上限（字节/秒），None 表示不限速，Some(0) 表示阻断上传。
    pub up_limit: Option<u64>,
    /// 一键断网（丢弃该程序所有上下行数据包）。
    pub blocked: bool,
    /// 规则总开关（false 时规则保留但暂不生效）。
    pub enabled: bool,
    /// 可选的流量阈值配额配置。
    pub quota: Option<QuotaConfig>,
}

impl AppRule {
    pub fn new(exe_path: impl Into<String>) -> Self {
        Self {
            exe_path: exe_path.into().to_lowercase(),
            down_limit: None,
            up_limit: None,
            blocked: false,
            enabled: true,
            quota: None,
        }
    }

    /// 该规则是否配置了任意有效管控策略。
    pub fn has_any_control(&self) -> bool {
        self.blocked
            || self.down_limit.is_some()
            || self.up_limit.is_some()
            || self.quota.as_ref().is_some_and(|q| q.enabled)
    }
}

/// 实时计算出的配额使用进度与触发状态。
#[derive(Debug, Clone, Default)]
pub struct QuotaStatus {
    pub period: QuotaPeriod,
    pub used_bytes: u64,
    pub limit_bytes: u64,
    pub exceeded: bool,
    pub action: QuotaAction,
}

impl QuotaStatus {
    pub fn ratio(&self) -> f32 {
        if self.limit_bytes == 0 {
            return 0.0;
        }
        (self.used_bytes as f64 / self.limit_bytes as f64) as f32
    }
}

/// 网络适配器（网卡）介质分类。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum AdapterKind {
    Ethernet,
    Wifi,
    Cellular,
    TunVpn,
    Virtual,
    Loopback,
    #[default]
    Other,
}

impl AdapterKind {
    /// 是否属于物理硬件联网网卡（用于物理总速率去重，避免与 TUN/虚拟网卡重复计费）。
    pub fn is_physical(self) -> bool {
        matches!(
            self,
            AdapterKind::Ethernet | AdapterKind::Wifi | AdapterKind::Cellular
        )
    }
}

/// 单个网络适配器的实时与硬件画像。
#[derive(Debug, Clone, Default)]
pub struct AdapterInfo {
    pub if_idx: u32,
    /// Windows 网卡友好名称（如 WLAN、以太网、Meta、Tailscale）。
    pub name: String,
    /// 硬件或虚拟驱动描述（如 Intel Wi-Fi 6E、Wintun Userspace Tunnel）。
    pub description: String,
    pub kind: AdapterKind,
    /// 是否为真实物理硬件网卡。
    pub is_hardware: bool,
    pub is_up: bool,
    /// 协商链路速率（bits/sec）。
    pub link_speed_bps: u64,
    pub ipv4: Vec<String>,
    pub in_errors: u64,
    pub out_errors: u64,
    pub in_discards: u64,
    pub out_discards: u64,
    /// 当前秒该网卡捕获到的下行速率（B/s）。
    pub down_rate: u64,
    /// 当前秒该网卡捕获到的上行速率（B/s）。
    pub up_rate: u64,
}

/// 单条流量的路由与代理类型判定。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum TrafficRoute {
    /// 经物理网卡直接访问公网。
    #[default]
    Direct,
    /// 经 TUN / VPN 虚拟隧道网卡（或命中 Fake-IP 段）。
    TunProxy,
    /// 经本机 HTTP / SOCKS5 代理端口转发。
    LocalProxy,
    /// 局域网内网通信（RFC1918 / Link-Local / 同接口子网）。
    Lan,
    /// 多播或广播流量（如 mDNS 224.0.0.251、SSDP）。
    Multicast,
    /// 普通本机回环进程间通信（非代理）。
    Loopback,
}

impl TrafficRoute {
    pub fn is_proxy(self) -> bool {
        matches!(self, TrafficRoute::TunProxy | TrafficRoute::LocalProxy)
    }
}

/// TCP 连接状态机（对应 Windows MIB_TCP_STATE）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum TcpConnState {
    #[default]
    Unknown,
    Closed,
    Listen,
    SynSent,
    SynRcvd,
    Established,
    FinWait1,
    FinWait2,
    CloseWait,
    Closing,
    LastAck,
    TimeWait,
    DeleteTcb,
}

impl TcpConnState {
    pub fn from_mib(dw_state: u32) -> Self {
        match dw_state {
            1 => Self::Closed,
            2 => Self::Listen,
            3 => Self::SynSent,
            4 => Self::SynRcvd,
            5 => Self::Established,
            6 => Self::FinWait1,
            7 => Self::FinWait2,
            8 => Self::CloseWait,
            9 => Self::Closing,
            10 => Self::LastAck,
            11 => Self::TimeWait,
            12 => Self::DeleteTcb,
            _ => Self::Unknown,
        }
    }

    pub fn short_label(self) -> &'static str {
        match self {
            Self::Established => "EST",
            Self::SynSent => "SYN",
            Self::SynRcvd => "SYNR",
            Self::FinWait1 => "FW1",
            Self::FinWait2 => "FW2",
            Self::CloseWait => "CW",
            Self::Closing => "CLSG",
            Self::LastAck => "LACK",
            Self::TimeWait => "TW",
            Self::Listen => "LST",
            Self::Closed => "CLSD",
            Self::DeleteTcb => "DEL",
            Self::Unknown => "",
        }
    }
}

/// 可执行文件 Authenticode 数字签名状态。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SignatureStatus {
    /// 已通过系统信任校验，附带签发主体名称（如 Microsoft Windows、Google LLC）。
    Signed(String),
    /// 未签名或校验未通过。
    Unsigned,
    /// 无法读取（虚拟合成项或路径不存在）。
    Unknown,
}

/// 单条活跃网络连接明细。
#[derive(Debug, Clone)]
pub struct ConnectionInfo {
    /// IANA 协议号（6 = TCP, 17 = UDP）。
    pub protocol: u8,
    pub local: SocketAddr,
    pub remote: Option<SocketAddr>,
    pub pid: u32,
    /// 归属网卡索引（0 表示未知或回环）。
    pub if_idx: u32,
    /// 归属网卡友好名称（如 WLAN、以太网、Meta）。
    pub adapter_name: String,
    pub adapter_kind: AdapterKind,
    /// 路由类型（公网直连 / TUN 隧道 / 本地代理 / 局域网 / 多播 / 回环）。
    pub route: TrafficRoute,
    /// 嗅探或 DNS 解析得到的真实目标域名（SNI / HTTP Host / DNS ETW / 代理目标）。
    pub domain: Option<String>,
    /// 若经本地代理转发，记录对端代理监听程序名（如 mihomo.exe）。
    pub proxy_peer: Option<String>,
    /// TCP 连接状态（UDP 为 Unknown）。
    pub tcp_state: TcpConnState,
    /// 若归属系统宿主服务（如 svchost.exe），记录具体服务名（如 wuauserv）。
    pub service_name: Option<String>,
    /// 实时平滑延迟（ms），来源于内核 TCP EStats 或 SYN/SYN-ACK 握手耗时。
    pub rtt_ms: Option<u32>,
    /// 观测到的最低延迟（ms）。
    pub min_rtt_ms: Option<u32>,
    /// 累计重传分段数（来自 TCP EStats）。
    pub retrans_pkts: u32,
    /// 重传比例百分比（0.0 ~ 100.0）。
    pub retrans_pct: Option<f32>,
    /// 该连接当前下行速率（B/s）。
    pub down_rate: u64,
    /// 该连接当前上行速率（B/s）。
    pub up_rate: u64,
    /// 该连接累计下载字节数。
    pub down_total: u64,
    /// 该连接累计上传字节数。
    pub up_total: u64,
    /// 上次看到活跃流量的 Unix 秒级时间戳。
    pub last_active_ts: i64,
}

impl ConnectionInfo {
    pub fn protocol_label(&self) -> &'static str {
        match self.protocol {
            6 => "TCP",
            17 => "UDP",
            1 => "ICMP",
            58 => "ICMPv6",
            _ => "OTHER",
        }
    }
}

/// 单个程序下某个具体子进程（PID）的流量统计（用于任务管理器式展开子项）。
#[derive(Debug, Clone, Default)]
pub struct ChildPidStats {
    pub pid: u32,
    pub down_rate: u64,
    pub up_rate: u64,
    pub session_down: u64,
    pub session_up: u64,
    pub connection_count: usize,
    /// 若该 PID 托管了 Windows 系统服务（如 svchost.exe），列出服务名。
    pub service_name: Option<String>,
    /// 进程启动命令行摘要（便于区分 python / node / java 等同宿主多脚本）。
    pub command_line: Option<String>,
}

impl ChildPidStats {
    pub fn session_total(&self) -> u64 {
        self.session_down.saturating_add(self.session_up)
    }
}

/// 单个程序（按 exe_path 聚合）的实时与本次运行统计。
#[derive(Debug, Clone, Default)]
pub struct ProcessStats {
    pub pid: u32,
    pub exe_path: String,
    /// 可执行文件名（如 chrome.exe）。
    pub name: String,
    /// 从 PE 版本信息解析出的友好软件名（如 Google Chrome、微信）。
    pub display_title: String,
    pub down_rate: u64,
    pub up_rate: u64,
    /// 本次打开工具后的累计下载字节。
    pub session_down: u64,
    /// 本次打开工具后的累计上传字节。
    pub session_up: u64,
    /// 近 60 秒下行速率序列（最新在末尾）。
    pub down_history: Vec<u64>,
    /// 近 60 秒上行速率序列（最新在末尾）。
    pub up_history: Vec<u64>,
    /// 活跃连接数。
    pub connection_count: usize,
    /// 主导流量所使用的网卡索引与名称。
    pub primary_adapter_idx: u32,
    pub primary_adapter_name: String,
    pub primary_adapter_kind: AdapterKind,
    /// 该程序涉及的全部网卡索引（用于按网卡筛选）。
    pub adapters_used: Vec<u32>,
    /// 该程序活跃连接涉及的路由类型列表（按流量权重降序）。
    pub routes_used: Vec<TrafficRoute>,
    /// 实时直连公网速率（下+上，B/s）。
    pub direct_rate: u64,
    /// 实时代理流量速率（TUN + 本地代理，B/s）。
    pub proxy_rate: u64,
    /// 实时局域网流量速率（B/s）。
    pub lan_rate: u64,
    /// 该程序关联的系统服务名列表（对 svchost.exe 等宿主进程尤为关键）。
    pub services: Vec<String>,
    /// 代表 PID 的完整启动命令行（可读时填充）。
    pub command_line: Option<String>,
    /// 该程序下的所有活跃子进程明细（按速率/流量排序）。
    pub children: Vec<ChildPidStats>,
    /// 活跃连接明细（已按流量/活跃度排序）。
    pub connections: Vec<ConnectionInfo>,
    /// 若配置了已启用的流量阈值，则为当前周期的配额状态。
    pub quota_status: Option<QuotaStatus>,
}

impl ProcessStats {
    pub fn total_rate(&self) -> u64 {
        self.down_rate.saturating_add(self.up_rate)
    }

    pub fn session_total(&self) -> u64 {
        self.session_down.saturating_add(self.session_up)
    }
}

/// 后端以 1 Hz 推送给 UI 的状态快照。
#[derive(Debug, Clone)]
pub struct Snapshot {
    pub mode: CaptureMode,
    pub processes: HashMap<String, ProcessStats>,
    pub rules: HashMap<String, AppRule>,
    /// 本机网络适配器实时画像列表（按物理优先 + 活跃速率排序）。
    pub adapters: Vec<AdapterInfo>,
    /// 当前是否处于 Windows 按流量计费网络（如手机热点 / 蜂窝网络）。
    pub is_metered: bool,
    /// 检测到的 Windows 系统代理服务器地址（如 127.0.0.1:7890）。
    pub system_proxy_server: Option<String>,
    /// 是否存在处于活动状态的 TUN / VPN 虚拟网卡。
    pub has_tun_adapter: bool,
    /// 真实物理网卡出口下行速率（已消除 TUN 与本地代理双计）。
    pub total_down_rate: u64,
    /// 真实物理网卡出口上行速率（已消除 TUN 与本地代理双计）。
    pub total_up_rate: u64,
    pub session_total_down: u64,
    pub session_total_up: u64,
    /// 全局近 60 秒真实物理出口下行速率序列（由后端维护，窗口隐藏期间也不断档）。
    pub global_down_history: Vec<u64>,
    /// 全局近 60 秒真实物理出口上行速率序列。
    pub global_up_history: Vec<u64>,
    pub paused: bool,
}

impl Default for Snapshot {
    fn default() -> Self {
        Self {
            mode: CaptureMode::FullDriver,
            processes: HashMap::new(),
            rules: HashMap::new(),
            adapters: Vec::new(),
            is_metered: false,
            system_proxy_server: None,
            has_tun_adapter: false,
            total_down_rate: 0,
            total_up_rate: 0,
            session_total_down: 0,
            session_total_up: 0,
            global_down_history: vec![0; GLOBAL_HISTORY_LEN],
            global_up_history: vec![0; GLOBAL_HISTORY_LEN],
            paused: false,
        }
    }
}

/// 历史统计分析时间范围。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HistoryRange {
    /// 近 1 小时（按分钟分桶）。
    LastHour,
    /// 今日 / 近 24 小时（按小时分桶）。
    Today,
    /// 近 7 天（按天分桶）。
    Last7Days,
    /// 近 30 天（按天分桶）。
    Last30Days,
    /// 全部历史（按天分桶）。
    AllTime,
}

impl HistoryRange {
    pub const ALL: [HistoryRange; 5] = [
        HistoryRange::LastHour,
        HistoryRange::Today,
        HistoryRange::Last7Days,
        HistoryRange::Last30Days,
        HistoryRange::AllTime,
    ];
}

/// 历史时间分布柱状图的单个时间桶。
#[derive(Debug, Clone)]
pub struct HistoryBucket {
    pub label: String,
    pub full_label: String,
    pub down_bytes: u64,
    pub up_bytes: u64,
}

impl HistoryBucket {
    pub fn total_bytes(&self) -> u64 {
        self.down_bytes.saturating_add(self.up_bytes)
    }
}

/// 历史分析中单个程序的流量排行条目。
#[derive(Debug, Clone)]
pub struct HistoryAppRow {
    pub exe_path: String,
    pub app_name: String,
    pub down_bytes: u64,
    pub up_bytes: u64,
}

/// 历史分析查询完整结果。
#[derive(Debug, Clone, Default)]
pub struct HistoryReport {
    pub range: Option<HistoryRange>,
    pub total_down: u64,
    pub total_up: u64,
    pub buckets: Vec<HistoryBucket>,
    pub apps: Vec<HistoryAppRow>,
}

impl HistoryReport {
    pub fn total_bytes(&self) -> u64 {
        self.total_down.saturating_add(self.total_up)
    }
}

/// UI 发送给后端的控制指令。
#[derive(Debug, Clone)]
pub enum Command {
    /// 新建或更新单程序管控规则。
    SetRule(AppRule),
    /// 删除单程序管控规则。
    RemoveRule(String),
    /// 切换一键断网状态。
    ToggleBlock { exe_path: String, blocked: bool },
    /// 快速调整下载限速，保留后台最近保存的上传和配额配置。
    QuickDownLimit {
        exe_path: String,
        down_limit: Option<u64>,
    },
    /// 依据后台最新状态切换规则启停。
    ToggleRuleEnabled(String),
    /// 重置本次打开软件以来的实时累计计数。
    ResetSessionStats,
    /// 暂停或恢复监控采样（暂停时不限速、仅直通）。
    TogglePause,
    /// 请求后端查询指定范围的历史分析报告。
    QueryHistory(HistoryRange),
    /// 清空历史统计数据（保留规则和设置）。
    ClearHistory,
    /// 按需开启或关闭对指定程序的深度连接诊断（TCP EStats 延迟与重传率采集）。
    InspectProcess(Option<String>),
    /// 强制断开单条活跃 TCP 连接（SetTcpEntry + WinDivert 双向 RST）。
    KillConnection {
        protocol: u8,
        local: SocketAddr,
        remote: SocketAddr,
    },
    /// 异步持久化用户偏好设置（复用后端 SQLite 连接，避免 UI 线程重复建连阻塞）。
    SaveSettings(AppSettings),
    /// 通知后端主窗口可见状态（隐藏到托盘时跳过构建 UI 明细并按需静默唤醒）。
    SetUiVisible(bool),
    /// 优雅退出并持久化所有数据。
    Shutdown,
}

fn default_true() -> bool {
    true
}

/// 持久化用户界面偏好设置。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AppSettings {
    /// 语言配置："auto"（跟随系统）、"zh-CN"、"en-US"。
    pub language: String,
    /// 是否使用深色主题。
    pub dark_mode: bool,
    /// 点击关闭按钮时最小化到系统托盘。
    pub close_to_tray: bool,
    /// 最小化窗口时自动隐藏到托盘。
    pub minimize_to_tray: bool,
    /// 开机自启时静默最小化到系统托盘。
    #[serde(default = "default_true")]
    pub start_minimized: bool,
    /// 置顶固定的程序键列表（按置顶先后顺序锁定在列表最上方，不随网速跳动）。
    #[serde(default)]
    pub pinned_apps: Vec<String>,
    /// 是否在列表中显示未归属底层流量行。
    #[serde(default = "default_true")]
    pub show_unattributed: bool,
    /// 预留：启动时自动检查版本更新。
    #[serde(default = "default_true")]
    pub auto_check_updates: bool,
    /// 实时监控页自定义列宽权重（7 列，拖拽调节后持久化）。
    #[serde(default)]
    pub monitor_col_weights: Option<[f32; 7]>,
    /// 历史分析页自定义列宽权重（7 列，拖拽调节后持久化）。
    #[serde(default)]
    pub history_col_weights: Option<[f32; 7]>,
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            language: "auto".to_string(),
            dark_mode: true,
            close_to_tray: true,
            minimize_to_tray: false,
            start_minimized: true,
            pinned_apps: Vec::new(),
            show_unattributed: true,
            auto_check_updates: true,
            monitor_col_weights: None,
            history_col_weights: None,
        }
    }
}
