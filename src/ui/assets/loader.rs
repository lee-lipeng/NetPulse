//! 文件图标与签名查询共用一个后台线程。任务和结果有上限，UI 不等待磁盘或 Shell。

use crate::backend::app_meta::{AppIconRgba, extract_real_app_icon, inspect_file_signature};
use crate::types::SignatureStatus;
use crossbeam_channel::{Receiver, Sender, bounded};
use eframe::egui;
use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize};

const QUEUE_CAPACITY: usize = 64;

#[derive(Clone, Copy)]
pub(super) enum Kind {
    Icon,
    Signature,
}

struct Request {
    path: String,
    kind: Kind,
    wake: egui::Context,
}

pub(super) enum Asset {
    Icon(Option<AppIconRgba>),
    Signature(SignatureStatus),
}

pub(super) struct Loader {
    requests: Sender<Request>,
    pub(super) results: Receiver<(String, Asset)>,
}

impl Default for Loader {
    fn default() -> Self {
        let (requests, work) = bounded::<Request>(QUEUE_CAPACITY);
        let (done, results) = bounded(QUEUE_CAPACITY);
        let spawned = std::thread::Builder::new()
            .name("app-assets".into())
            .spawn(move || {
                // SHGetFileInfo 要求在调用它的线程上初始化 COM。
                let com = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.is_ok();
                for request in work {
                    let asset = match request.kind {
                        Kind::Icon if com => Asset::Icon(extract_real_app_icon(&request.path)),
                        Kind::Icon => Asset::Icon(None),
                        Kind::Signature => Asset::Signature(inspect_file_signature(&request.path)),
                    };
                    if done.send((request.path, asset)).is_err() {
                        break;
                    }
                    request.wake.request_repaint();
                }
                if com {
                    unsafe { CoUninitialize() }
                }
            });
        if let Err(error) = spawned {
            tracing::warn!(%error, "程序图标与签名查询线程启动失败");
        }
        Self { requests, results }
    }
}

impl Loader {
    pub(super) fn request(&self, ctx: &egui::Context, path: &str, kind: Kind) -> bool {
        self.requests
            .try_send(Request {
                path: path.to_owned(),
                kind,
                wake: ctx.clone(),
            })
            .is_ok()
    }
}
