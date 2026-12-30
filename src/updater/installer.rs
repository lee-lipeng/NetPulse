//! 下载至独占临时文件，读回验证后保持只读句柄，直到交给 Windows 启动。

use super::release::{self, ReleaseInfo};
use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::os::windows::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use windows::Win32::Security::Cryptography::{
    BCRYPT_HASH_HANDLE, BCRYPT_SHA256_ALG_HANDLE, BCRYPT_USE_SYSTEM_PREFERRED_RNG,
    BCryptCreateHash, BCryptDestroyHash, BCryptFinishHash, BCryptGenRandom, BCryptHashData,
};
use windows::Win32::Storage::FileSystem::FILE_SHARE_READ;

const MAX_INSTALLER_BYTES: u64 = 128 * 1024 * 1024;
const MIN_INSTALLER_BYTES: u64 = 64 * 1024;
const CHUNK_BYTES: usize = 32 * 1024;
const PROGRESS_INTERVAL_BYTES: u64 = 64 * 1024;

struct Sha256(BCRYPT_HASH_HANDLE);

impl Drop for Sha256 {
    fn drop(&mut self) {
        unsafe {
            let _ = BCryptDestroyHash(self.0);
        }
    }
}

fn sha256(mut input: impl Read) -> anyhow::Result<String> {
    let mut raw = BCRYPT_HASH_HANDLE::default();
    unsafe { BCryptCreateHash(BCRYPT_SHA256_ALG_HANDLE, &mut raw, None, None, 0) }.ok()?;
    let hash = Sha256(raw);
    let mut chunk = [0; CHUNK_BYTES];
    loop {
        let length = input.read(&mut chunk)?;
        if length == 0 {
            break;
        }
        unsafe { BCryptHashData(hash.0, &chunk[..length], 0) }.ok()?;
    }
    let mut digest = [0; 32];
    unsafe { BCryptFinishHash(hash.0, &mut digest, 0) }.ok()?;
    use std::fmt::Write;
    let mut hex = String::with_capacity(digest.len() * 2);
    for byte in digest {
        write!(hex, "{byte:02x}")?;
    }
    Ok(hex)
}

#[derive(Debug)]
struct TemporaryPath(PathBuf);

impl Drop for TemporaryPath {
    fn drop(&mut self) {
        // 安装程序启动后可能仍在占用文件，此时交给系统临时目录清理。
        if let Err(error) = std::fs::remove_file(&self.0) {
            tracing::debug!(%error, "无法移除临时安装包");
        }
    }
}

#[derive(Debug)]
pub struct VerifiedInstaller {
    // 声明顺序保证先关闭文件句柄再清理路径。
    _lock: File,
    temp: TemporaryPath,
}

impl VerifiedInstaller {
    pub(super) fn path(&self) -> &Path {
        &self.temp.0
    }
}

pub(super) fn download_installer(
    info: &ReleaseInfo,
    progress: impl FnMut(u64, Option<u64>),
) -> Result<VerifiedInstaller, String> {
    let asset = info.asset()?;
    let digest = info.expected_checksum()?;
    let response = release::download(&asset.url)?;
    let total = expected_length(asset.size, response.content_length)?;
    receive(response, total, &digest, progress).map_err(|error| format!("{error:#}"))
}

fn expected_length(metadata: Option<u64>, header: Option<u64>) -> Result<Option<u64>, String> {
    if let (Some(expected), Some(actual)) = (metadata, header)
        && actual != expected
    {
        return Err("Installer size differs from the release metadata".into());
    }
    let total = metadata.or(header);
    if total.is_some_and(|n| !(MIN_INSTALLER_BYTES..=MAX_INSTALLER_BYTES).contains(&n)) {
        return Err("Unexpected installer size".into());
    }
    Ok(total)
}

fn receive(
    mut input: impl Read,
    total: Option<u64>,
    digest: &str,
    mut progress: impl FnMut(u64, Option<u64>),
) -> anyhow::Result<VerifiedInstaller> {
    let mut random = [0u8; 16];
    unsafe { BCryptGenRandom(None, &mut random, BCRYPT_USE_SYSTEM_PREFERRED_RNG) }.ok()?;
    let path = std::env::temp_dir().join(format!(
        "{}-{:032x}-setup.exe",
        env!("CARGO_PKG_NAME"),
        u128::from_le_bytes(random)
    ));
    // 创建成功后才接管清理责任，避免覆盖或移除其他进程已存在的文件。
    let writer = OpenOptions::new()
        .create_new(true)
        .write(true)
        .share_mode(0)
        .open(&path)?;
    let temp = TemporaryPath(path);
    let mut writer = writer;
    let mut buffer = [0u8; CHUNK_BYTES];
    let mut downloaded = 0u64;
    let mut reported = 0u64;
    loop {
        let n = input.read(&mut buffer)?;
        if n == 0 {
            break;
        }
        downloaded += n as u64;
        anyhow::ensure!(
            downloaded
                <= total
                    .unwrap_or(MAX_INSTALLER_BYTES)
                    .min(MAX_INSTALLER_BYTES),
            "Installer exceeds expected size"
        );
        writer.write_all(&buffer[..n])?;
        if downloaded - reported >= PROGRESS_INTERVAL_BYTES {
            reported = downloaded;
            progress(downloaded, total);
        }
    }
    anyhow::ensure!(
        downloaded >= MIN_INSTALLER_BYTES && total.is_none_or(|n| n == downloaded),
        "Incomplete installer"
    );
    writer.flush()?;
    drop(writer);

    let mut reader = OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ.0)
        .open(&temp.0)?;
    anyhow::ensure!(
        reader.metadata()?.len() == downloaded,
        "Unexpected installer length"
    );
    let mut header = [0; 64];
    reader.read_exact(&mut header)?;
    let pe_offset = u32::from_le_bytes(header[60..64].try_into()?) as u64;
    anyhow::ensure!(
        &header[..2] == b"MZ" && pe_offset + 4 <= downloaded,
        "Invalid Windows executable"
    );
    reader.seek(SeekFrom::Start(pe_offset))?;
    let mut signature = [0; 4];
    reader.read_exact(&mut signature)?;
    anyhow::ensure!(&signature == b"PE\0\0", "Invalid PE signature");
    reader.rewind()?;
    anyhow::ensure!(sha256(&reader)? == digest, "Installer SHA-256 mismatch");
    progress(downloaded, total);
    Ok(VerifiedInstaller {
        _lock: reader,
        temp,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    // 由独立的 .NET SHA256.HashData 计算，仅用于固定测试数据。
    const DIGEST: &str = "5a75fb21ee71ae70261a4014ce8ef2308f0d0642616e1a619ee46fa37bc1cfb3";

    fn fixture() -> Vec<u8> {
        let mut data = vec![0; 65_536];
        data[..2].copy_from_slice(b"MZ");
        data[60] = 128;
        data[128..130].copy_from_slice(b"PE");
        data
    }

    #[test]
    fn validates_full_file_and_prevents_changes_before_launch() {
        let input = fixture();
        let result = receive(
            input.as_slice(),
            Some(input.len() as u64),
            DIGEST,
            |_, _| {},
        )
        .unwrap();
        let path = result.path().to_owned();
        assert!(OpenOptions::new().write(true).open(&path).is_err());
        assert!(File::open(&path).is_ok());
        drop(result);
        assert!(!path.exists());
    }

    #[test]
    fn rejects_bad_digests_interrupted_transfers_and_mismatched_sizes() {
        let mut data = fixture();
        let length = data.len() as u64;
        assert!(expected_length(Some(length), Some(length + 1)).is_err());
        assert!(expected_length(None, Some(MAX_INSTALLER_BYTES + 1)).is_err());
        assert!(receive(data.as_slice(), Some(length + 1), DIGEST, |_, _| {}).is_err());
        assert!(receive(data.as_slice(), Some(length - 1), DIGEST, |_, _| {}).is_err());
        data[256] ^= 1;
        let error = receive(data.as_slice(), None, DIGEST, |_, _| {}).unwrap_err();
        assert!(error.to_string().contains("SHA-256"));
        data[128] = 0;
        assert!(
            receive(data.as_slice(), None, DIGEST, |_, _| {})
                .unwrap_err()
                .to_string()
                .contains("PE")
        );
    }

    #[test]
    #[ignore = "显式联网检查 GitHub 当前安装包，验证后删除临时文件，不执行安装"]
    fn verify_published_installer_without_launching() {
        let info = release::check_latest_release().unwrap().expect("release");
        let verified = download_installer(&info, |_, _| {}).unwrap();
        eprintln!(
            "verified {} ({} bytes)",
            info.tag,
            verified.path().metadata().unwrap().len()
        );
    }
}
