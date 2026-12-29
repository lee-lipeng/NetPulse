//! Windows 高权限开机自启管理（基于任务计划程序 `schtasks`）。
//!
//! 由于 NetPulse 需要管理员权限加载 WinDivert 驱动，传统注册表 `Run` 键在 UAC 开启时
//! 会被系统静默拦截；通过任务计划程序创建 `/RL HIGHEST` 登录触发任务可稳定无弹窗自启。

use std::os::windows::process::CommandExt;
use std::process::Command;

const TASK_NAME: &str = "NetPulseAutoStart";
/// 启动参数：开机自启时静默驻留系统托盘。
pub const START_MINIMIZED_FLAG: &str = "--minimized";
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// 查询当前是否已注册开机自启任务。
pub fn is_enabled() -> bool {
    Command::new("schtasks")
        .args(["/Query", "/TN", TASK_NAME])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .is_ok_and(|out| out.status.success())
}

/// 开启或关闭高权限开机自启。
pub fn set_enabled(enable: bool, start_minimized: bool) -> Result<(), String> {
    if !enable {
        let out = Command::new("schtasks")
            .args(["/Delete", "/TN", TASK_NAME, "/F"])
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            .map_err(|e| e.to_string())?;
        if out.status.success() || !is_enabled() {
            return Ok(());
        }
        return Err(decode_cmd_err(&out.stderr, &out.stdout));
    }

    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let exe_str = exe.to_string_lossy();
    let tr = if start_minimized {
        format!("\"{exe_str}\" {START_MINIMIZED_FLAG}")
    } else {
        format!("\"{exe_str}\"")
    };

    let out = Command::new("schtasks")
        .args([
            "/Create",
            "/TN",
            TASK_NAME,
            "/TR",
            &tr,
            "/SC",
            "ONLOGON",
            "/RL",
            "HIGHEST",
            "/F",
        ])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map_err(|e| e.to_string())?;

    if out.status.success() {
        Ok(())
    } else {
        Err(decode_cmd_err(&out.stderr, &out.stdout))
    }
}

fn decode_cmd_err(stderr: &[u8], stdout: &[u8]) -> String {
    let raw = if !stderr.is_empty() { stderr } else { stdout };
    let text = String::from_utf8_lossy(raw).trim().to_string();
    if text.is_empty() {
        "schtasks failed (administrator privileges required)".to_string()
    } else {
        text
    }
}
