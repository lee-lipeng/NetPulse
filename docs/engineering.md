# NetPulse 工程与验证说明

## 运行时边界

| 模块 | 职责 | 约束 |
| --- | --- | --- |
| `main.rs`、`backend/mod.rs` | 启动、降级、关闭和等待后台线程 | 先加载历史与规则，再打开网络接收句柄。窗口退出时等待最终入库 |
| `backend/engine.rs`、`packet.rs`、`shaping.rs` | 收发、包头校验、按程序和方向整形 | 队列同时限制包数和字节数，发送在队列锁外进行。只有成功发出的包参与流量结算 |
| `backend/flows/`、`sockets.rs`、`adapters.rs` | 连接归属、路由与速率快照 | 路径、服务与网卡查询尽量在流表锁外完成。明细只取最活跃连接，汇总使用完整计数 |
| `backend/inspect.rs`、`inspect/dns.rs`、`dns_etw.rs` | 首包解析与域名缓存 | 校验长度、指针及别名关系。域名有时效，缓存规模有上限 |
| `backend/aggregator.rs`、`accounting.rs`、`quota.rs` | 串行处理命令、流量增量和配额 | 规则持久化成功后才生效。查询、清空历史和重置本次会话各有独立语义 |
| `storage/db.rs` | SQLite 事务、历史查询、设置和清理 | 批量写入失败可重试。日界线按本地日历计算，近 7 天和近 30 天均包含今天 |
| `backend/events.rs`、`ui/` | 最新快照、列表、图表、交互与后台资源加载 | 界面不直连数据库。图标与签名由有界队列加载，隐藏窗口时跳过进程和连接明细 |
| `updater/` | GitHub 元数据、WinHTTP 传输与安装包验证 | 下载前检查目标版本和资产，下载后校验长度、文件格式和 SHA-256，失败时禁止启动 |

正常退出会提交未满一个采样周期的流量。强制终止进程或断电仍可能丢失尚未提交的增量。应用重启时读取已提交的本地历史和规则。

## 修改配置

- 版本、仓库链接和最低 Rust 版本在 [Cargo.toml](../Cargo.toml) 维护。驱动目录由 [.cargo/config.toml](../.cargo/config.toml) 指定，版本和许可证由构建脚本从驱动目录的上级读取。
- [网络分类特征](../assets/network-signatures.json) 维护代理进程名和网卡关键词。[限速预设](../assets/rate-presets.json) 按实际速率升序排列，`quick` 决定是否同时显示在底栏。两份资源均随程序编译，修改后需要重新构建。
- 运行时设置与历史使用现有用户数据库。测试使用内存库或隔离的临时文件。不要用正式用户数据库运行写入、回滚或清空测试。

## 回归与性能

常规检查使用 [README 中的命令](../README.md#从源码构建)。以下命令可单独复测高连接数场景、域名缓存以及真实 GitHub 下载。联网测试不执行安装程序。

```powershell
cargo test --locked -- --test-threads=1 --nocapture busy_flow_table domain_cache_handles
cargo test --locked updater::installer::tests::verify_published_installer_without_launching -- --ignored --exact --nocapture
```

流表场景对 2,048 条连接处理 65,536 次归属查询与记账，再结算一次隐藏状态并生成八次可见视图。断言同时覆盖应用总量、子进程总数、明细上限和历史增量。比较性能时须采用相同的测试代码、编译优化、工具链与机器，交替重复运行并比较中位数。这里的耗时只衡量合成负载下的内部处理，不代表网络吞吐、丢包率或整机 CPU 占用。

默认测试还覆盖 Windows 本地套接字表、SQLite 写入失败与恢复、日期边界、UI 多帧布局及更新包校验。需要额外在隔离的 Windows 环境确认驱动实流量、管理员授权、系统托盘、真实开机自启、显卡渲染和升级后的业务数据。不要在正在使用的网络上执行断网测试。

## 发布

CI 和发布工作流共用 [Windows 验证步骤](../.github/actions/verify-windows/action.yml)。在 Windows 托管运行器上执行格式、Clippy、测试、Release 构建和分发包检查，随后静默安装、同版本覆盖安装并卸载。安装期间不启动主程序。便携包和安装目录逐文件核对哈希。

独立启动安装程序时按当前 Windows 显示语言匹配，忽略之前的安装语言。应用内升级通过 `/LANG` 传递当前界面语言。安装测试分别覆盖首次自动选择、显式中英文、上次语言与系统不一致时的自动选择。每轮核对向导日志、注册表安装语言和已安装文件。中文许可页的译文取自 `packaging/languages/License.zh-CN.txt`，打包时追加根目录 `LICENSE` 原文。

发布标签必须等于 `v` 加 Cargo 的正式版本号。发布流程在上传前复查标签指向，在上传后校验每个附件的远端 SHA-256。替换既有版本时应先保存原附件和摘要，完成验证后再更新指定标签和对应附件。同版本用户需要手动安装。
