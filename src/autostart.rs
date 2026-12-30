//! Windows 高权限开机自启管理（基于任务计划程序 `schtasks`）。
//!
//! 由于 NetPulse 需要管理员权限加载 WinDivert 驱动，传统注册表 `Run` 键在 UAC 开启时
//! 会被系统静默拦截；通过任务计划程序创建 `/RL HIGHEST` 登录触发任务可稳定无弹窗自启。

use std::ffi::OsString;
use std::os::windows::{ffi::OsStringExt, process::CommandExt};
use std::path::PathBuf;
use std::process::Command;

use windows::Win32::Foundation::MAX_PATH;
use windows::Win32::System::SystemInformation::GetSystemDirectoryW;
use windows::Win32::System::Threading::CREATE_NO_WINDOW;

const TASK_NAME: &str = "NetPulseAutoStart";
/// 启动参数：开机自启时静默驻留系统托盘。
pub const START_MINIMIZED_FLAG: &str = "--minimized";

/// 只允许调用系统目录内的任务计划程序，避免管理员进程从工作目录或 PATH 解析命令。
fn scheduler() -> Result<Command, String> {
    let mut dir = [0u16; MAX_PATH as usize + 1];
    let len = unsafe { GetSystemDirectoryW(Some(&mut dir)) } as usize;
    if len == 0 || len >= dir.len() {
        return Err(std::io::Error::last_os_error().to_string());
    }
    let system = PathBuf::from(OsString::from_wide(&dir[..len]));
    let mut cmd = Command::new(system.join("schtasks.exe"));
    cmd.creation_flags(CREATE_NO_WINDOW.0);
    Ok(cmd)
}

/// 查询当前是否已注册开机自启任务。
pub fn is_enabled() -> Result<bool, String> {
    scheduler()?
        .args(["/Query", "/TN", TASK_NAME])
        .output()
        .map(|out| out.status.success())
        .map_err(|err| err.to_string())
}

/// 开启或关闭高权限开机自启。
pub fn set_enabled(enable: bool, start_minimized: bool) -> Result<(), String> {
    if !enable {
        let out = scheduler()?
            .args(["/Delete", "/TN", TASK_NAME, "/F"])
            .output()
            .map_err(|e| e.to_string())?;
        if out.status.success() {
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

    let out = scheduler()?
        .args([
            "/Create", "/TN", TASK_NAME, "/TR", &tr, "/SC", "ONLOGON", "/RL", "HIGHEST", "/F",
        ])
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scheduler_uses_the_absolute_windows_path() {
        let command = scheduler().unwrap();
        let program = std::path::Path::new(command.get_program());
        assert!(program.is_absolute());
        assert!(program.is_file());
    }
}
