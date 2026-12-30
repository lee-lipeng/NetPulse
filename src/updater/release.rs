//! 根据包元数据确定唯一的 GitHub 仓库、版本标签和 Windows 安装资产。

use super::{CURRENT_VERSION, http};
use semver::Version;
use serde::Deserialize;

const REPOSITORY: &str = env!("CARGO_PKG_REPOSITORY");
const RELEASES_TAG_BASE: &str = concat!(env!("CARGO_PKG_REPOSITORY"), "/releases/tag/");
const RELEASES_LATEST_URL: &str = concat!(env!("CARGO_PKG_REPOSITORY"), "/releases/latest");
const ASSET_BASE: &str = concat!(env!("CARGO_PKG_REPOSITORY"), "/releases/download/");
const MAX_JSON_BYTES: u64 = 512 * 1024;
const MAX_CHECKSUM_BYTES: u64 = 64 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleaseInfo {
    pub tag: String,
    pub release_url: String,
    version: Version,
    installer: Option<Asset>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Asset {
    pub name: String,
    pub url: String,
    pub size: Option<u64>,
    sha256: Option<String>,
}

impl ReleaseInfo {
    fn from_tag(tag: String) -> Result<Self, String> {
        let version = tag
            .strip_prefix('v')
            .and_then(|raw| Version::parse(raw).ok())
            .ok_or("Invalid release tag")?;
        Ok(Self {
            release_url: format!("{RELEASES_TAG_BASE}{tag}"),
            tag,
            version,
            installer: None,
        })
    }

    fn expected_setup(&self) -> Asset {
        let name = format!("NetPulse-{}-win64-setup.exe", self.tag);
        let url = format!("{ASSET_BASE}{}/{name}", self.tag);
        Asset {
            name,
            url,
            size: None,
            sha256: None,
        }
    }

    pub(super) fn newer_than_current(&self) -> bool {
        Version::parse(CURRENT_VERSION)
            .is_ok_and(|current| self.version.cmp_precedence(&current).is_gt())
    }

    pub fn has_installer(&self) -> bool {
        self.installer.is_some()
    }

    pub(super) fn asset(&self) -> Result<&Asset, String> {
        self.installer
            .as_ref()
            .ok_or_else(|| "No setup asset for this release".into())
    }

    pub(super) fn expected_checksum(&self) -> Result<String, String> {
        let asset = self.asset()?;
        if let Some(digest) = &asset.sha256 {
            return Ok(digest.clone());
        }
        let url = format!("{ASSET_BASE}{}/SHA256SUMS.txt", self.tag);
        let bytes = download(&url)?.body(MAX_CHECKSUM_BYTES)?;
        checksum_for(&bytes, &asset.name)
    }
}

fn api_latest_url() -> Result<String, String> {
    let path = REPOSITORY
        .strip_prefix("https://github.com/")
        .ok_or("Invalid repository")?;
    Ok(format!(
        "https://api.github.com/repos/{path}/releases/latest"
    ))
}

pub(super) fn check_latest_release() -> Result<Option<ReleaseInfo>, String> {
    let api = api_latest_url()?;
    match http::get(&api, &["Accept: application/vnd.github+json"]) {
        Ok(response) if response.status == 200 => {
            if response.final_url != api {
                return Err("Unexpected API destination".into());
            }
            parse_github_release_json(&response.body(MAX_JSON_BYTES)?).map(Some)
        }
        Ok(response) if response.status == 404 => Ok(None),
        // API 限流或不可用时使用网页的 latest 跳转。下载仍需校验同一版本的哈希清单。
        _ => {
            let response = http::head(RELEASES_LATEST_URL)?;
            if response.status == 404 {
                return Ok(None);
            }
            if response.status != 200 {
                return Err(format!("HTTP {}", response.status));
            }
            let tag = extract_tag_from_release_url(&response.final_url)
                .ok_or("Unexpected release destination")?;
            let mut info = ReleaseInfo::from_tag(tag)?;
            info.installer = Some(info.expected_setup());
            Ok(Some(info))
        }
    }
}

#[derive(Deserialize)]
struct GhReleasePayload {
    tag_name: String,
    #[serde(default)]
    assets: Vec<GhAssetPayload>,
}

#[derive(Deserialize)]
struct GhAssetPayload {
    name: String,
    browser_download_url: String,
    size: Option<u64>,
    digest: Option<String>,
}

fn parse_github_release_json(body: &[u8]) -> Result<ReleaseInfo, String> {
    let payload: GhReleasePayload =
        serde_json::from_slice(body).map_err(|e| format!("Invalid release JSON: {e}"))?;
    let mut info = ReleaseInfo::from_tag(payload.tag_name)?;
    let mut setup = info.expected_setup();
    for asset in payload.assets {
        if asset.name != setup.name {
            continue;
        }
        if info.installer.is_some() || asset.browser_download_url != setup.url {
            return Err("Unexpected installer source".into());
        }
        setup.sha256 = match asset.digest {
            Some(raw) => Some(valid_digest(
                raw.strip_prefix("sha256:")
                    .ok_or("Unexpected digest format")?,
            )?),
            None => None,
        };
        setup.size = asset.size;
        info.installer = Some(setup.clone());
    }
    Ok(info)
}

fn extract_tag_from_release_url(url: &str) -> Option<String> {
    let tag = url
        .strip_prefix(RELEASES_TAG_BASE)?
        .split(['?', '#'])
        .next()?;
    ReleaseInfo::from_tag(tag.to_owned())
        .ok()
        .map(|info| info.tag)
}

fn valid_digest(raw: &str) -> Result<String, String> {
    if raw.len() != 64 || !raw.bytes().all(|c| c.is_ascii_hexdigit()) {
        return Err("Invalid SHA-256 checksum".into());
    }
    Ok(raw.to_ascii_lowercase())
}

fn checksum_for(bytes: &[u8], expected_name: &str) -> Result<String, String> {
    let text = std::str::from_utf8(bytes).map_err(|e| e.to_string())?;
    let mut found = None;
    for line in text.lines() {
        let mut fields = line.trim_start_matches('\u{feff}').split_ascii_whitespace();
        if let (Some(hash), Some(name), None) = (fields.next(), fields.next(), fields.next())
            && name.trim_start_matches('*') == expected_name
        {
            if found.is_some() {
                return Err("Ambiguous SHA-256 entries".into());
            }
            found = Some(valid_digest(hash)?);
        }
    }
    found.ok_or_else(|| "Missing SHA-256 checksum".into())
}

fn is_trusted_download_url(url: &str) -> bool {
    url.starts_with(ASSET_BASE)
        || url.starts_with("https://objects.githubusercontent.com/")
        || url.starts_with("https://release-assets.githubusercontent.com/")
}

pub(super) fn download(url: &str) -> Result<http::Response, String> {
    if !url.starts_with(ASSET_BASE) {
        return Err("Unexpected download source".into());
    }
    let response = http::get(url, &[])?;
    if response.status != 200 {
        return Err(format!("Download failed (HTTP {})", response.status));
    }
    if !is_trusted_download_url(&response.final_url) {
        return Err("Redirected to untrusted host".into());
    }
    Ok(response)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn is_newer_version(current: &str, latest: &str) -> bool {
        let tag = format!("v{}", latest.strip_prefix('v').unwrap_or(latest));
        let info = ReleaseInfo::from_tag(tag).unwrap();
        let current = Version::parse(current).unwrap();
        info.version.cmp_precedence(&current).is_gt()
    }

    #[test]
    fn parses_and_compares_semver_tags() {
        assert!(is_newer_version("0.1.0", "v0.1.1"));
        assert!(is_newer_version("0.1.0", "v0.2.0"));
        assert!(is_newer_version("0.2.0", "v0.10.0"));
        assert!(is_newer_version("0.1.0-beta.1", "0.1.0"));
        assert!(!is_newer_version("0.1.0", "v0.1.0"));
        assert!(!is_newer_version("0.2.0", "v0.1.9"));
        assert!(is_newer_version("0.2.0-beta.2", "v0.2.0-beta.10"));
        assert!(!is_newer_version("0.2.0", "v0.2.0+build"));
        for tag in ["", "vv1.2.3", "v0.2.3/other", "v1.2", "v1.02.3"] {
            assert!(ReleaseInfo::from_tag(tag.to_owned()).is_err());
        }
    }

    #[test]
    fn parses_github_release_json_and_picks_windows_setup_asset() {
        let json = br#"{
            "tag_name": "v0.2.0",
            "html_url": "https://github.com/lee-lipeng/NetPulse/releases/tag/v0.2.0",
            "assets": [
                {
                    "name": "NetPulse-v0.2.0-win64-portable.zip",
                    "browser_download_url": "https://github.com/lee-lipeng/NetPulse/releases/download/v0.2.0/NetPulse-v0.2.0-win64-portable.zip",
                    "size": 8500000
                },
                {
                    "name": "NetPulse-v0.2.0-win64-setup.exe",
                    "browser_download_url": "https://github.com/lee-lipeng/NetPulse/releases/download/v0.2.0/NetPulse-v0.2.0-win64-setup.exe",
                    "size": 9200000
                }
            ]
        }"#;
        let info = parse_github_release_json(json).unwrap();
        assert_eq!(info.tag, "v0.2.0");
        assert_eq!(info.version.to_string(), "0.2.0");
        assert_eq!(
            info.release_url,
            "https://github.com/lee-lipeng/NetPulse/releases/tag/v0.2.0"
        );
        assert_eq!(
            Some(info.asset().unwrap().name.as_str()),
            Some("NetPulse-v0.2.0-win64-setup.exe")
        );
        assert_eq!(info.asset().unwrap().size, Some(9_200_000));
    }

    #[test]
    fn extracts_tag_from_releases_redirect_url() {
        assert_eq!(
            extract_tag_from_release_url(
                "https://github.com/lee-lipeng/NetPulse/releases/tag/v0.2.1"
            ),
            Some("v0.2.1".to_string())
        );
        assert_eq!(
            extract_tag_from_release_url("https://github.com/lee-lipeng/NetPulse/releases"),
            None
        );
    }

    #[test]
    fn validates_trusted_https_download_urls() {
        assert!(is_trusted_download_url(
            "https://github.com/lee-lipeng/NetPulse/releases/download/v0.2.0/NetPulse-v0.2.0-win64-setup.exe"
        ));
        assert!(is_trusted_download_url(
            "https://objects.githubusercontent.com/github-production-release-asset/12345"
        ));
        assert!(!is_trusted_download_url(
            "http://github.com/lee-lipeng/NetPulse/releases/download/v0.2.0/NetPulse.exe"
        ));
        assert!(!is_trusted_download_url(
            "https://evil.example.com/setup.exe"
        ));
    }

    #[test]
    fn only_exact_repository_asset_and_digest_can_be_used() {
        let info = ReleaseInfo::from_tag("v1.2.3".into()).unwrap();
        let mut data = serde_json::json!({
            "tag_name": info.tag, "html_url": "https://example.org/",
            "assets": [{"name": "other.exe", "browser_download_url": "https://example.org/other.exe"}]
        });
        let parse =
            |v: &serde_json::Value| parse_github_release_json(&serde_json::to_vec(v).unwrap());
        let none = parse(&data).unwrap();
        assert!(!none.has_installer());
        assert_eq!(none.release_url, info.release_url);
        data["assets"][0]["name"] = info.expected_setup().name.into();
        assert!(parse(&data).is_err());
        data["assets"][0]["browser_download_url"] = info.expected_setup().url.into();
        data["assets"][0]["digest"] = "sha256:invalid".into();
        assert!(parse(&data).is_err());
        let hash = "ab".repeat(32);
        data["assets"][0]["digest"] = format!("sha256:{hash}").into();
        assert_eq!(parse(&data).unwrap().expected_checksum().unwrap(), hash);
        let line = format!("{hash}  setup.exe\r\n");
        assert_eq!(checksum_for(line.as_bytes(), "setup.exe").unwrap(), hash);
        assert!(checksum_for(line.as_bytes(), "other.exe").is_err());
        assert!(checksum_for(line.repeat(2).as_bytes(), "setup.exe").is_err());
        assert!(!is_trusted_download_url(
            "https://release-assets.githubusercontent.com.evil.example/file"
        ));
    }
}
