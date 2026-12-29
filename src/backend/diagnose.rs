//! WinDivert 驱动初始化失败的友好中文/英文原因诊断。

use windivert::error::{WinDivertError, WinDivertOpenError};

use crate::elevation::is_elevated;
use crate::i18n::{tr, trf};

const ERROR_DRIVER_BLOCKED: i32 = 1275;

pub fn explain_open_error(err: &WinDivertError) -> String {
    match err {
        WinDivertError::Open(WinDivertOpenError::AccessDenied) => {
            if is_elevated() {
                tr!(DiagAccessDeniedAdmin).to_string()
            } else {
                tr!(DiagAccessDeniedNotAdmin).to_string()
            }
        }
        WinDivertError::Open(WinDivertOpenError::MissingSYS) => {
            tr!(DiagDriverMissing).to_string()
        }
        WinDivertError::IOError(io) if io.raw_os_error() == Some(ERROR_DRIVER_BLOCKED) => {
            tr!(DiagDriverBlocked).to_string()
        }
        _ => trf!(DiagGenericError, err = err),
    }
}
