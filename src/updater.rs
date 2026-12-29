//! In-app update checker and verified binary updater backed by GitHub Releases.
//!
//! Network requests happen only when the user explicitly clicks Check / Update
//! in Settings. Downloads are pinned to HTTPS GitHub release hosts, verified
//! against the matching `*-SHA256SUMS.txt` asset before extraction, and
//! committed in one filesystem operation.

use anyhow::{Context, Result, anyhow, bail};
use futures_util::StreamExt;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::cmp::Ordering;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering as AtomicOrdering};
use std::time::Duration;
use uuid::Uuid;

pub const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");
pub const IS_OFFICIAL_BUILD: bool = match option_env!("UTTER_OFFICIAL_BUILD") {
    Some(value) => matches!(value.as_bytes(), b"1"),
    None => false,
};
pub const RELEASES_API_URL: &str =
    "https://api.github.com/repos/ostaver/utter-harness/releases/latest";
pub const RELEASES_PAGE_URL: &str = "https://github.com/ostaver/utter-harness/releases";
pub const RELAUNCH_ARG: &str = "--utter-updated";

const USER_AGENT: &str = concat!("utter-harness/", env!("CARGO_PKG_VERSION"));
const MAX_RELEASE_JSON_BYTES: usize = 2 * 1024 * 1024;
const MAX_CHECKSUM_BYTES: usize = 64 * 1024;
const MAX_ARCHIVE_BYTES: u64 = 256 * 1024 * 1024;
const MAX_EXTRACTED_BINARY_BYTES: u64 = 256 * 1024 * 1024;
const MAX_REDIRECTS: usize = 5;
const CHECK_TIMEOUT: Duration = Duration::from_secs(20);
const DOWNLOAD_IDLE_TIMEOUT: Duration = Duration::from_secs(60);

/// Parsed semantic version (e.g. `v0.5.0` or `0.5.0-rc.1`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SemVer {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
    pub pre: Option<String>,
}

impl SemVer {
    pub fn parse(raw: &str) -> Option<Self> {
        let trimmed = raw.trim();
        let without_v = trimmed
            .strip_prefix('v')
            .or_else(|| trimmed.strip_prefix('V'))
            .unwrap_or(trimmed);
        let without_build = without_v.split('+').next()?;
        let (core, pre) = match without_build.split_once('-') {
            Some((c, p)) if !p.is_empty() => (c, Some(p.to_string())),
            Some(_) => return None,
            None => (without_build, None),
        };
        let mut parts = core.split('.');
        let major = parts.next()?.parse::<u64>().ok()?;
        let minor = parts.next()?.parse::<u64>().ok()?;
        let patch = parts.next()?.parse::<u64>().ok()?;
        if parts.next().is_some() {
            return None;
        }
        Some(Self {
            major,
            minor,
            patch,
            pre,
        })
    }

    pub fn display_clean(&self) -> String {
        match &self.pre {
            Some(pre) => format!("{}.{}.{}-{pre}", self.major, self.minor, self.patch),
            None => format!("{}.{}.{}", self.major, self.minor, self.patch),
        }
    }
}

impl Ord for SemVer {
    fn cmp(&self, other: &Self) -> Ordering {
        (self.major, self.minor, self.patch)
            .cmp(&(other.major, other.minor, other.patch))
            .then_with(|| match (&self.pre, &other.pre) {
                (None, None) => Ordering::Equal,
                (None, Some(_)) => Ordering::Greater,
                (Some(_), None) => Ordering::Less,
                (Some(a), Some(b)) => compare_prerelease(a, b),
            })
    }
}

impl PartialOrd for SemVer {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

fn compare_prerelease(a: &str, b: &str) -> Ordering {
    for (pa, pb) in a.split('.').zip(b.split('.')) {
        let ord = match (pa.parse::<u64>(), pb.parse::<u64>()) {
            (Ok(na), Ok(nb)) => na.cmp(&nb),
            (Ok(_), Err(_)) => Ordering::Less,
            (Err(_), Ok(_)) => Ordering::Greater,
            (Err(_), Err(_)) => pa.cmp(pb),
        };
        if ord != Ordering::Equal {
            return ord;
        }
    }
    a.split('.').count().cmp(&b.split('.').count())
}

#[derive(Debug, Clone, Deserialize)]
struct GitHubRelease {
    tag_name: String,
    #[serde(default)]
    html_url: String,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
    #[serde(default)]
    assets: Vec<GitHubAsset>,
}

#[derive(Debug, Clone, Deserialize)]
struct GitHubAsset {
    name: String,
    browser_download_url: String,
    #[serde(default)]
    size: u64,
}

/// Matched downloadable archive and its companion SHA-256 checksum asset.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleaseAssetPair {
    pub archive_name: String,
    pub archive_url: String,
    pub archive_size: u64,
    pub checksums_name: String,
    pub checksums_url: String,
}

/// Summary of the latest published GitHub Release.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleaseInfo {
    pub version: String,
    pub tag_name: String,
    pub html_url: String,
    pub notes_excerpt: Option<String>,
    pub assets: Option<ReleaseAssetPair>,
}

/// Outcome of checking GitHub Releases against the running version.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateCheckOutcome {
    UpToDate {
        current: String,
        latest: String,
    },
    Available {
        release: ReleaseInfo,
        install_support: InstallSupport,
    },
}

/// Where the current installation lives and whether in-place replacement is allowed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InstallTarget {
    WindowsExe { exe_path: PathBuf },
    MacAppBundle { app_bundle: PathBuf },
    UnixBinary { exe_path: PathBuf },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InstallSupport {
    Supported(InstallTarget),
    DevBuild,
    ReadOnly,
    Unsupported,
}

/// Request persisted across GPUI shutdown so `main` spawns the updated binary
/// only after state flushes and `profile.lock` is released.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RestartRequest {
    Binary(PathBuf),
    #[cfg(windows)]
    WindowsStaged {
        staged: PathBuf,
        relaunch: bool,
    },
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    MacAppBundle(PathBuf),
}

/// Progress messages streamed from the background updater task to the UI.
#[derive(Debug, Clone)]
pub enum UpdateProgress {
    Downloading { downloaded: u64, total: Option<u64> },
    Verifying,
    Installing,
    ReadyToRestart(RestartRequest),
    Cancelled,
    Failed(String),
}

/// Validates that a URL points to an allowed GitHub release host over HTTPS.
pub fn is_allowed_update_url(url: &reqwest::Url, allow_loopback: bool) -> bool {
    if !url.username().is_empty() || url.password().is_some() {
        return false;
    }
    let Some(host) = url.host_str() else {
        return false;
    };
    let host_lower = host.to_ascii_lowercase();
    if allow_loopback
        && matches!(url.scheme(), "http" | "https")
        && (host_lower == "127.0.0.1" || host_lower == "localhost" || host_lower == "::1")
    {
        return true;
    }
    if url.scheme() != "https" {
        return false;
    }
    matches!(
        host_lower.as_str(),
        "api.github.com"
            | "github.com"
            | "objects.githubusercontent.com"
            | "release-assets.githubusercontent.com"
    ) || host_lower.ends_with(".githubusercontent.com")
}

pub(crate) fn hex_lower(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

fn build_update_client(allow_loopback: bool, timeout: Option<Duration>) -> Result<reqwest::Client> {
    let policy = reqwest::redirect::Policy::custom(move |attempt| {
        if attempt.previous().len() >= MAX_REDIRECTS {
            attempt.error(anyhow!("too many redirects"))
        } else if !is_allowed_update_url(attempt.url(), allow_loopback) {
            let host = attempt.url().host_str().unwrap_or("<unknown>").to_string();
            attempt.error(anyhow!("blocked redirect to untrusted host: {host}"))
        } else {
            attempt.follow()
        }
    });
    let mut builder = reqwest::Client::builder()
        .user_agent(USER_AGENT)
        .redirect(policy)
        .connect_timeout(Duration::from_secs(15));
    if let Some(t) = timeout {
        builder = builder.timeout(t);
    }
    builder.build().context("build update HTTP client")
}

fn current_os_arch() -> (&'static str, &'static str) {
    (std::env::consts::OS, std::env::consts::ARCH)
}

fn select_platform_assets(
    assets: &[GitHubAsset],
    os: &str,
    arch: &str,
    allow_loopback: bool,
) -> Option<ReleaseAssetPair> {
    let candidates: Vec<&str> = match (os, arch) {
        ("windows", "x86_64") => vec!["-windows-x86_64.zip"],
        ("macos", "aarch64") => vec!["-macos-universal.zip", "-macos-arm64.zip"],
        ("macos", "x86_64") => vec!["-macos-universal.zip", "-macos-x86_64.zip"],
        ("linux", "x86_64") => vec!["-linux-x86_64.tar.gz"],
        ("linux", "aarch64") => vec!["-linux-aarch64.tar.gz"],
        _ => return None,
    };

    for suffix in candidates {
        let Some(archive) = assets
            .iter()
            .find(|a| a.name.ends_with(suffix) && !a.name.ends_with(".sig"))
        else {
            continue;
        };
        let checksums_name = if let Some(stem) = archive.name.strip_suffix(".tar.gz") {
            format!("{stem}-SHA256SUMS.txt")
        } else if let Some(stem) = archive.name.strip_suffix(".zip") {
            format!("{stem}-SHA256SUMS.txt")
        } else {
            continue;
        };
        let Some(checksums) = assets.iter().find(|a| a.name == checksums_name) else {
            continue;
        };
        let Ok(archive_url) = reqwest::Url::parse(&archive.browser_download_url) else {
            continue;
        };
        let Ok(checksums_url) = reqwest::Url::parse(&checksums.browser_download_url) else {
            continue;
        };
        if !is_allowed_update_url(&archive_url, allow_loopback)
            || !is_allowed_update_url(&checksums_url, allow_loopback)
        {
            continue;
        }
        return Some(ReleaseAssetPair {
            archive_name: archive.name.clone(),
            archive_url: archive.browser_download_url.clone(),
            archive_size: archive.size,
            checksums_name: checksums.name.clone(),
            checksums_url: checksums.browser_download_url.clone(),
        });
    }
    None
}

fn summarize_release_notes(body: Option<&str>) -> Option<String> {
    let body = body?;
    for raw_line in body.lines() {
        let trimmed = raw_line.trim();
        if trimmed.is_empty()
            || trimmed.starts_with('#')
            || trimmed.starts_with("---")
            || trimmed.starts_with("<!--")
        {
            continue;
        }
        let cleaned = trimmed.trim_start_matches(['-', '*', '•', ' ']).trim();
        if cleaned.is_empty() {
            continue;
        }
        let excerpt: String = cleaned.chars().take(160).collect();
        return Some(if cleaned.chars().count() > 160 {
            format!("{excerpt}…")
        } else {
            excerpt
        });
    }
    None
}

/// Checks GitHub Releases for a newer version than `CURRENT_VERSION`.
pub async fn check_for_updates() -> Result<UpdateCheckOutcome> {
    let (os, arch) = current_os_arch();
    let support = detect_install_support();
    check_for_updates_from(RELEASES_API_URL, CURRENT_VERSION, os, arch, support, false).await
}

async fn check_for_updates_from(
    api_url: &str,
    current_version: &str,
    os: &str,
    arch: &str,
    install_support: InstallSupport,
    allow_loopback: bool,
) -> Result<UpdateCheckOutcome> {
    let parsed_url = reqwest::Url::parse(api_url).context("invalid releases URL")?;
    if !is_allowed_update_url(&parsed_url, allow_loopback) {
        bail!("refused to check updates from untrusted host");
    }
    let client = build_update_client(allow_loopback, Some(CHECK_TIMEOUT))?;
    let resp = client
        .get(parsed_url)
        .header(reqwest::header::ACCEPT, "application/vnd.github+json")
        .header("X-GitHub-Api-Version", "2022-11-28")
        .send()
        .await
        .context("could not reach GitHub Releases")?;

    let status = resp.status();
    if status == reqwest::StatusCode::FORBIDDEN || status == reqwest::StatusCode::TOO_MANY_REQUESTS
    {
        bail!("GitHub rate limit reached. Try again later or open Releases.");
    }
    if status == reqwest::StatusCode::NOT_FOUND {
        bail!("No published releases found yet.");
    }
    if !status.is_success() {
        bail!("GitHub Releases returned HTTP {}", status.as_u16());
    }

    let bytes = read_limited_bytes(resp, MAX_RELEASE_JSON_BYTES, None).await?;
    let release: GitHubRelease =
        serde_json::from_slice(&bytes).context("invalid GitHub Release response")?;
    if release.draft || release.prerelease {
        bail!("latest release is not a stable release");
    }

    let latest_ver = SemVer::parse(&release.tag_name)
        .ok_or_else(|| anyhow!("unrecognized release version: {}", release.tag_name))?;
    let current_ver = SemVer::parse(current_version)
        .ok_or_else(|| anyhow!("unrecognized current version: {current_version}"))?;

    if latest_ver <= current_ver {
        return Ok(UpdateCheckOutcome::UpToDate {
            current: current_ver.display_clean(),
            latest: latest_ver.display_clean(),
        });
    }

    let html_url = reqwest::Url::parse(&release.html_url)
        .ok()
        .filter(|u| is_allowed_update_url(u, allow_loopback))
        .map(|u| u.to_string())
        .unwrap_or_else(|| RELEASES_PAGE_URL.to_string());

    let assets = select_platform_assets(&release.assets, os, arch, allow_loopback);
    Ok(UpdateCheckOutcome::Available {
        release: ReleaseInfo {
            version: latest_ver.display_clean(),
            tag_name: release.tag_name,
            html_url,
            notes_excerpt: summarize_release_notes(release.body.as_deref()),
            assets,
        },
        install_support,
    })
}

async fn read_limited_bytes(
    resp: reqwest::Response,
    max_bytes: usize,
    cancel: Option<&AtomicBool>,
) -> Result<Vec<u8>> {
    if let Some(len) = resp.content_length()
        && len as usize > max_bytes
    {
        bail!("response exceeds size cap ({max_bytes} bytes)");
    }
    let mut out = Vec::new();
    let mut stream = resp.bytes_stream();
    while let Some(next) = tokio::time::timeout(DOWNLOAD_IDLE_TIMEOUT, stream.next())
        .await
        .context("timed out while reading response")?
    {
        if cancel.is_some_and(|c| c.load(AtomicOrdering::Relaxed)) {
            bail!("cancelled");
        }
        let chunk = next.context("failed while reading response")?;
        if out.len().saturating_add(chunk.len()) > max_bytes {
            bail!("response exceeds size cap ({max_bytes} bytes)");
        }
        out.extend_from_slice(&chunk);
    }
    Ok(out)
}

/// Parses a `SHA256SUMS.txt` file and extracts the 64-character lowercase hex
/// digest matching `expected_filename`.
pub fn parse_sha256_for_asset(sums_text: &str, expected_filename: &str) -> Option<String> {
    for line in sums_text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let mut parts = trimmed.splitn(2, |c: char| c.is_ascii_whitespace());
        let hash = parts.next()?.trim();
        let rest = parts.next()?.trim();
        let filename = rest
            .strip_prefix('*')
            .unwrap_or(rest)
            .strip_prefix("./")
            .unwrap_or(rest.strip_prefix('*').unwrap_or(rest));
        if filename == expected_filename
            && hash.len() == 64
            && hash.bytes().all(|b| b.is_ascii_hexdigit())
        {
            return Some(hash.to_ascii_lowercase());
        }
    }
    None
}

/// Inspects the running executable path to determine whether in-place updating
/// is supported, blocked by a Cargo dev build, or blocked by directory permissions.
pub fn detect_install_support() -> InstallSupport {
    let Ok(raw_exe) = std::env::current_exe() else {
        return InstallSupport::Unsupported;
    };
    let exe_path = dunce::canonicalize(&raw_exe).unwrap_or(raw_exe);
    detect_install_support_for_path(
        &exe_path,
        std::env::consts::OS,
        IS_OFFICIAL_BUILD,
        cfg!(debug_assertions),
    )
}

fn detect_install_support_for_path(
    exe_path: &Path,
    os: &str,
    official: bool,
    debug: bool,
) -> InstallSupport {
    if is_development_build_for(official, debug, Some(exe_path)) {
        return InstallSupport::DevBuild;
    }

    match os {
        "windows" => {
            let Some(dir) = exe_path.parent() else {
                return InstallSupport::Unsupported;
            };
            if is_dir_writable(dir) {
                InstallSupport::Supported(InstallTarget::WindowsExe {
                    exe_path: exe_path.to_path_buf(),
                })
            } else {
                InstallSupport::ReadOnly
            }
        }
        "macos" => {
            if let Some(bundle) = enclosing_macos_app_bundle(exe_path) {
                if bundle.starts_with("/Volumes/") {
                    return InstallSupport::ReadOnly;
                }
                let Some(parent) = bundle.parent() else {
                    return InstallSupport::Unsupported;
                };
                if is_dir_writable(parent) {
                    InstallSupport::Supported(InstallTarget::MacAppBundle { app_bundle: bundle })
                } else {
                    InstallSupport::ReadOnly
                }
            } else {
                let Some(dir) = exe_path.parent() else {
                    return InstallSupport::Unsupported;
                };
                if is_dir_writable(dir) {
                    InstallSupport::Supported(InstallTarget::UnixBinary {
                        exe_path: exe_path.to_path_buf(),
                    })
                } else {
                    InstallSupport::ReadOnly
                }
            }
        }
        "linux" => {
            let Some(dir) = exe_path.parent() else {
                return InstallSupport::Unsupported;
            };
            if is_dir_writable(dir) {
                InstallSupport::Supported(InstallTarget::UnixBinary {
                    exe_path: exe_path.to_path_buf(),
                })
            } else {
                InstallSupport::ReadOnly
            }
        }
        _ => InstallSupport::Unsupported,
    }
}

fn is_development_build_for(
    is_official_build: bool,
    debug_assertions: bool,
    exe_path: Option<&Path>,
) -> bool {
    debug_assertions || !is_official_build || exe_path.is_some_and(is_cargo_dev_build)
}

/// Returns `true` when running a debug build, a source build compiled without
/// `UTTER_OFFICIAL_BUILD=1`, or an executable located inside a Cargo `target/`
/// directory.
pub fn is_development_build() -> bool {
    static CACHED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *CACHED.get_or_init(|| {
        let exe_path = std::env::current_exe()
            .ok()
            .map(|raw| dunce::canonicalize(&raw).unwrap_or(raw));
        is_development_build_for(
            IS_OFFICIAL_BUILD,
            cfg!(debug_assertions),
            exe_path.as_deref(),
        )
    })
}

fn is_cargo_dev_build(exe_path: &Path) -> bool {
    let mut cur = exe_path.parent();
    for _ in 0..3 {
        let Some(dir) = cur else {
            break;
        };
        let is_profile_dir = dir
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|name| name == "debug" || name == "release");
        if is_profile_dir {
            // Handle both `target/debug/bin` and `target/<triple>/release/bin`.
            for ancestor in dir.ancestors().skip(1).take(2) {
                if ancestor.file_name().and_then(|n| n.to_str()) == Some("target")
                    && ancestor
                        .parent()
                        .is_some_and(|repo| repo.join("Cargo.toml").is_file())
                {
                    return true;
                }
            }
        }
        cur = dir.parent();
    }
    false
}

fn enclosing_macos_app_bundle(exe_path: &Path) -> Option<PathBuf> {
    // Expected layout: `<App>.app/Contents/MacOS/<binary>`
    let macos_dir = exe_path.parent()?;
    if macos_dir.file_name().and_then(|n| n.to_str()) != Some("MacOS") {
        return None;
    }
    let contents_dir = macos_dir.parent()?;
    if contents_dir.file_name().and_then(|n| n.to_str()) != Some("Contents") {
        return None;
    }
    let bundle = contents_dir.parent()?;
    let is_app = bundle
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("app"));
    is_app.then(|| bundle.to_path_buf())
}

fn is_dir_writable(dir: &Path) -> bool {
    let probe = dir.join(format!(".utter-write-probe-{}", Uuid::new_v4().simple()));
    match fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&probe)
    {
        Ok(file) => {
            drop(file);
            let _ = fs::remove_file(&probe);
            true
        }
        Err(_) => false,
    }
}

/// Downloads the release archive and companion SHA-256 file, verifies the digest,
/// extracts and swaps the installation in place, and reports progress over `tx`.
pub async fn download_and_install(
    assets: ReleaseAssetPair,
    target: InstallTarget,
    cancel: Arc<AtomicBool>,
    tx: flume::Sender<UpdateProgress>,
) {
    download_and_install_inner(assets, target, cancel, tx, false).await;
}

async fn download_and_install_inner(
    assets: ReleaseAssetPair,
    target: InstallTarget,
    cancel: Arc<AtomicBool>,
    tx: flume::Sender<UpdateProgress>,
    allow_loopback: bool,
) {
    let result = run_download_and_install(&assets, &target, &cancel, &tx, allow_loopback).await;
    match result {
        Ok(restart) => {
            let _ = tx.send(UpdateProgress::ReadyToRestart(restart));
        }
        Err(err) => {
            if cancel.load(AtomicOrdering::Relaxed) {
                let _ = tx.send(UpdateProgress::Cancelled);
            } else {
                let _ = tx.send(UpdateProgress::Failed(format!("{err:#}")));
            }
        }
    }
}

struct TempDirGuard(PathBuf);

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

async fn run_download_and_install(
    assets: &ReleaseAssetPair,
    target: &InstallTarget,
    cancel: &Arc<AtomicBool>,
    tx: &flume::Sender<UpdateProgress>,
    allow_loopback: bool,
) -> Result<RestartRequest> {
    let checksum_url =
        reqwest::Url::parse(&assets.checksums_url).context("invalid checksums URL")?;
    let archive_url = reqwest::Url::parse(&assets.archive_url).context("invalid archive URL")?;
    if !is_allowed_update_url(&checksum_url, allow_loopback)
        || !is_allowed_update_url(&archive_url, allow_loopback)
    {
        bail!("refused to download update from untrusted host");
    }

    let client = build_update_client(allow_loopback, None)?;

    // 1. Download and parse SHA256SUMS first so we fail fast if missing or invalid.
    let sums_resp = tokio::time::timeout(CHECK_TIMEOUT, client.get(checksum_url).send())
        .await
        .context("timed out downloading checksums")?
        .context("failed to download checksums")?;
    if !sums_resp.status().is_success() {
        bail!(
            "checksum download failed with HTTP {}",
            sums_resp.status().as_u16()
        );
    }
    let sums_bytes = read_limited_bytes(sums_resp, MAX_CHECKSUM_BYTES, Some(cancel)).await?;
    let sums_text = String::from_utf8(sums_bytes).context("checksums file is not valid UTF-8")?;
    let expected_sha = parse_sha256_for_asset(&sums_text, &assets.archive_name)
        .ok_or_else(|| anyhow!("no SHA-256 entry found for {}", assets.archive_name))?;

    // 2. Stream archive to a private staging directory inside the profile data dir.
    let stage_root = crate::storage::data_dir()
        .join("updates")
        .join(format!("stage-{}", Uuid::new_v4().simple()));
    fs::create_dir_all(&stage_root).context("create update staging directory")?;
    let _stage_guard = TempDirGuard(stage_root.clone());
    let archive_path = stage_root.join(&assets.archive_name);

    let archive_resp = tokio::time::timeout(CHECK_TIMEOUT, client.get(archive_url).send())
        .await
        .context("timed out starting update download")?
        .context("failed to start update download")?;
    if !archive_resp.status().is_success() {
        bail!(
            "update download failed with HTTP {}",
            archive_resp.status().as_u16()
        );
    }
    let total = archive_resp
        .content_length()
        .or((assets.archive_size > 0).then_some(assets.archive_size));
    if let Some(t) = total
        && t > MAX_ARCHIVE_BYTES
    {
        bail!("update archive exceeds maximum allowed size");
    }

    let mut file = File::create(&archive_path).context("create staged update archive")?;
    let mut hasher = Sha256::new();
    let mut downloaded: u64 = 0;
    let mut last_reported: u64 = 0;
    let _ = tx.send(UpdateProgress::Downloading {
        downloaded: 0,
        total,
    });

    let mut stream = archive_resp.bytes_stream();
    while let Some(next) = tokio::time::timeout(DOWNLOAD_IDLE_TIMEOUT, stream.next())
        .await
        .context("download timed out")?
    {
        if cancel.load(AtomicOrdering::Relaxed) {
            bail!("cancelled");
        }
        let chunk = next.context("network error while downloading update")?;
        downloaded = downloaded.saturating_add(chunk.len() as u64);
        if downloaded > MAX_ARCHIVE_BYTES {
            bail!("update archive exceeded size limit");
        }
        hasher.update(&chunk);
        file.write_all(&chunk)
            .context("write update archive to disk")?;
        // Throttle UI progress updates (~every 128 KiB).
        if downloaded.saturating_sub(last_reported) >= 128 * 1024
            || total.is_some_and(|t| downloaded >= t)
        {
            last_reported = downloaded;
            let _ = tx.send(UpdateProgress::Downloading { downloaded, total });
        }
    }
    file.flush().context("flush update archive")?;
    drop(file);

    // 3. Verify SHA-256 digest before extraction.
    let _ = tx.send(UpdateProgress::Verifying);
    let digest = hasher.finalize();
    let actual_sha = hex_lower(&digest);
    if actual_sha != expected_sha {
        bail!("checksum verification failed (archive may be corrupted or modified)");
    }

    if cancel.load(AtomicOrdering::Relaxed) {
        bail!("cancelled");
    }

    // 4. Extract and atomically swap the installed app off the async worker.
    let _ = tx.send(UpdateProgress::Installing);
    let target_clone = target.clone();
    let archive_path_clone = archive_path.clone();
    let restart = tokio::task::spawn_blocking(move || {
        install_verified_archive(&archive_path_clone, &target_clone)
    })
    .await
    .context("installer task interrupted")??;

    Ok(restart)
}

fn install_verified_archive(archive_path: &Path, target: &InstallTarget) -> Result<RestartRequest> {
    match target {
        InstallTarget::WindowsExe { exe_path } => install_windows_zip(archive_path, exe_path),
        InstallTarget::MacAppBundle { app_bundle } => {
            install_macos_app_zip(archive_path, app_bundle)
        }
        InstallTarget::UnixBinary { exe_path } => install_unix_binary(archive_path, exe_path),
    }
}

// A running Windows image cannot be replaced. Launch the verified image
// after shutdown; it can rename itself over the original once that exits.
#[cfg(windows)]
pub const INSTALL_ARG: &str = "--utter-finish-install";

#[cfg(windows)]
pub fn finish_windows_update(staged: &Path, relaunch: bool) -> io::Result<()> {
    let invalid = || io::Error::other("invalid update staging path");
    let dir = staged.parent().ok_or_else(invalid)?;
    let id = dir
        .file_name()
        .and_then(|name| name.to_str())
        .and_then(|name| name.strip_prefix(".utter-update-"))
        .ok_or_else(invalid)?;
    if Uuid::parse_str(id).is_err() {
        return Err(invalid());
    }
    let installed = dir
        .parent()
        .ok_or_else(invalid)?
        .join(staged.file_name().ok_or_else(invalid)?);
    // Only retry sharing/permission failures while the parent releases its
    // image. Never unlink the destination, even if replacement is denied.
    for attempt in 0..=50 {
        match fs::rename(staged, &installed) {
            Ok(()) => break,
            Err(err) if matches!(err.raw_os_error(), Some(5 | 32)) && attempt < 50 => {
                std::thread::sleep(Duration::from_millis(100));
            }
            Err(err) => return Err(err),
        }
    }
    let _ = fs::remove_dir(dir);
    if relaunch {
        spawn_relaunch(&RestartRequest::Binary(installed))?;
    }
    Ok(())
}

fn install_windows_zip(archive_path: &Path, exe_path: &Path) -> Result<RestartRequest> {
    let exe_dir = exe_path
        .parent()
        .ok_or_else(|| anyhow!("executable has no parent directory"))?;
    let name = exe_path.file_name().context("missing executable name")?;
    let stage = exe_dir.join(format!(".utter-update-{}", Uuid::new_v4().simple()));
    fs::create_dir(&stage).context("create Windows update staging directory")?;
    let staged_exe = stage.join(name);

    let extract_res = extract_zip_entry(
        archive_path,
        &["Utter Harness.exe", "utter-harness.exe"],
        &staged_exe,
    );
    if let Err(err) = extract_res {
        let _ = fs::remove_file(&staged_exe);
        let _ = fs::remove_dir(stage);
        return Err(err);
    }

    #[cfg(windows)]
    {
        Ok(RestartRequest::WindowsStaged {
            staged: staged_exe,
            relaunch: true,
        })
    }
    #[cfg(not(windows))]
    {
        let _guard = TempDirGuard(stage);
        fs::rename(staged_exe, exe_path).context("could not atomically replace executable")?;
        Ok(RestartRequest::Binary(exe_path.to_path_buf()))
    }
}

fn install_unix_binary(archive_path: &Path, exe_path: &Path) -> Result<RestartRequest> {
    let exe_dir = exe_path
        .parent()
        .ok_or_else(|| anyhow!("executable has no parent directory"))?;
    let staged = exe_dir.join(format!(".utter-update-{}", Uuid::new_v4().simple()));

    let is_zip = archive_path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("zip"));

    let extract_res = if is_zip {
        extract_zip_entry(archive_path, &["utter-harness"], &staged)
    } else {
        extract_tar_gz_binary(archive_path, "utter-harness", &staged)
    };
    if let Err(err) = extract_res {
        let _ = fs::remove_file(&staged);
        return Err(err);
    }

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&staged, fs::Permissions::from_mode(0o755))
            .context("set executable permissions on updated binary")?;
    }

    if let Err(err) = fs::rename(&staged, exe_path) {
        let _ = fs::remove_file(&staged);
        return Err(err).context("could not replace executable");
    }

    Ok(RestartRequest::Binary(exe_path.to_path_buf()))
}

#[cfg(target_os = "macos")]
fn install_macos_app_zip(archive_path: &Path, app_bundle: &Path) -> Result<RestartRequest> {
    let parent = app_bundle
        .parent()
        .ok_or_else(|| anyhow!("app bundle has no parent directory"))?;
    let stage_dir = parent.join(format!(".utter-update-{}", Uuid::new_v4().simple()));
    fs::create_dir(&stage_dir).context("create macOS update staging directory")?;
    let _guard = TempDirGuard(stage_dir.clone());

    let status = std::process::Command::new("/usr/bin/ditto")
        .arg("-x")
        .arg("-k")
        .arg(archive_path)
        .arg(&stage_dir)
        .status()
        .context("launch ditto to extract macOS update")?;
    if !status.success() {
        bail!("ditto failed to extract macOS app bundle");
    }

    let extracted_bundle = find_extracted_app_bundle(&stage_dir)
        .ok_or_else(|| anyhow!("macOS update archive did not contain an .app bundle"))?;
    let bin_inside = extracted_bundle
        .join("Contents")
        .join("MacOS")
        .join("utter-harness");
    if !bin_inside.is_file() {
        bail!("extracted macOS app bundle is missing Contents/MacOS/utter-harness");
    }

    // The old bundle lands inside our private staging directory. Even if
    // interrupted before cleanup, the public path always contains a bundle.
    swap_app_bundles(&extracted_bundle, app_bundle)?;

    Ok(RestartRequest::MacAppBundle(app_bundle.to_path_buf()))
}

#[cfg(target_os = "macos")]
fn swap_app_bundles(staged: &Path, installed: &Path) -> Result<()> {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;

    let from = CString::new(staged.as_os_str().as_bytes())?;
    let to = CString::new(installed.as_os_str().as_bytes())?;
    // SAFETY: both NUL-terminated paths live through the synchronous call.
    if unsafe { libc::renamex_np(from.as_ptr(), to.as_ptr(), libc::RENAME_SWAP) } != 0 {
        return Err(io::Error::last_os_error()).context("could not atomically swap app bundles");
    }
    Ok(())
}

#[cfg(not(target_os = "macos"))]
fn install_macos_app_zip(_archive_path: &Path, _app_bundle: &Path) -> Result<RestartRequest> {
    bail!("macOS app bundle replacement is only supported on macOS")
}

#[cfg(target_os = "macos")]
fn find_extracted_app_bundle(stage_dir: &Path) -> Option<PathBuf> {
    let preferred = stage_dir.join("Utter Harness.app");
    if preferred.is_dir() {
        return Some(preferred);
    }
    let entries = fs::read_dir(stage_dir).ok()?;
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir()
            && path
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| e.eq_ignore_ascii_case("app"))
        {
            return Some(path);
        }
    }
    None
}

fn entry_basename(raw_name: &str) -> Option<&str> {
    if raw_name.contains('\0') || raw_name.ends_with('/') || raw_name.ends_with('\\') {
        return None;
    }
    let normalized = raw_name.replace('\\', "/");
    if normalized.split('/').any(|seg| seg == "..") {
        return None;
    }
    raw_name
        .rsplit(['/', '\\'])
        .next()
        .filter(|s| !s.is_empty())
}

fn extract_zip_entry(archive_path: &Path, target_names: &[&str], dest: &Path) -> Result<()> {
    let file = File::open(archive_path).context("open downloaded zip archive")?;
    let mut zip = zip::ZipArchive::new(file).context("read downloaded zip archive")?;
    for i in 0..zip.len() {
        let mut entry = zip.by_index(i).context("read zip entry")?;
        if entry.is_dir() {
            continue;
        }
        let matches = entry
            .name()
            .ok()
            .and_then(|raw| {
                entry_basename(&raw).map(|base| {
                    target_names
                        .iter()
                        .any(|expected| base.eq_ignore_ascii_case(expected))
                })
            })
            .unwrap_or(false);
        if !matches {
            continue;
        }
        if entry.size() > MAX_EXTRACTED_BINARY_BYTES {
            bail!("extracted executable exceeds size limit");
        }
        let mut out = File::create(dest).context("create staged executable")?;
        copy_bounded(&mut entry, &mut out, MAX_EXTRACTED_BINARY_BYTES)?;
        out.sync_all().context("sync staged executable")?;
        return Ok(());
    }
    bail!("update archive did not contain the Utter Harness executable")
}

fn copy_bounded<R: Read, W: Write>(reader: &mut R, writer: &mut W, limit: u64) -> Result<u64> {
    let mut buf = [0u8; 64 * 1024];
    let mut total = 0u64;
    loop {
        let n = reader.read(&mut buf).context("read archive entry")?;
        if n == 0 {
            break;
        }
        total = total.saturating_add(n as u64);
        if total > limit {
            bail!("extracted file exceeds safety limit");
        }
        writer
            .write_all(&buf[..n])
            .context("write extracted file")?;
    }
    writer.flush().context("flush extracted file")?;
    Ok(total)
}

/// Pure-Rust POSIX ustar / GNU / PAX `.tar.gz` single-binary extractor (no extra crates needed).
fn extract_tar_gz_binary(archive_path: &Path, target_basename: &str, dest: &Path) -> Result<()> {
    let file = File::open(archive_path).context("open downloaded tar.gz archive")?;
    let mut gz = flate2::read::GzDecoder::new(file);
    let mut header = [0u8; 512];
    let mut long_name: Option<String> = None;

    loop {
        if !read_exact_or_eof(&mut gz, &mut header)? {
            break;
        }
        if header.iter().all(|&b| b == 0) {
            break;
        }
        let size =
            parse_tar_octal(&header[124..136]).ok_or_else(|| anyhow!("invalid tar entry size"))?;
        let typeflag = header[156];
        let padded_size = size.div_ceil(512).saturating_mul(512);
        let padding = padded_size.saturating_sub(size);

        // GNU LongName ('L') specifies the full path for the immediately following entry.
        if typeflag == b'L' {
            if size > 64 * 1024 {
                bail!("tar long name exceeds limit");
            }
            let mut name_buf = vec![0u8; size as usize];
            gz.read_exact(&mut name_buf).context("read tar long name")?;
            discard_bytes(&mut gz, padding)?;
            let name = String::from_utf8_lossy(&name_buf)
                .trim_end_matches('\0')
                .to_string();
            long_name = Some(name);
            continue;
        }

        // PAX extended header ('x') can carry a `path=` record for the next entry.
        if typeflag == b'x' {
            if size > 64 * 1024 {
                bail!("tar PAX header exceeds limit");
            }
            let mut pax_buf = vec![0u8; size as usize];
            gz.read_exact(&mut pax_buf).context("read tar PAX header")?;
            discard_bytes(&mut gz, padding)?;
            if let Some(p) = parse_pax_path(&pax_buf) {
                long_name = Some(p);
            }
            continue;
        }

        let entry_path = if let Some(name) = long_name.take() {
            name
        } else {
            let name = tar_cstr(&header[0..100]);
            let prefix = tar_cstr(&header[345..500]);
            if prefix.is_empty() {
                name
            } else {
                format!("{prefix}/{name}")
            }
        };

        let is_regular = typeflag == 0 || typeflag == b'0';
        let matches =
            is_regular && entry_basename(&entry_path).is_some_and(|base| base == target_basename);

        if matches {
            if size > MAX_EXTRACTED_BINARY_BYTES {
                bail!("extracted executable exceeds size limit");
            }
            let mut out = File::create(dest).context("create staged executable")?;
            let mut limited = (&mut gz).take(size);
            let copied = copy_bounded(&mut limited, &mut out, MAX_EXTRACTED_BINARY_BYTES)?;
            if copied != size {
                bail!("unexpected EOF while extracting tar entry");
            }
            out.sync_all().context("sync staged executable")?;
            return Ok(());
        } else {
            discard_bytes(&mut gz, padded_size)?;
        }
    }

    bail!("update archive did not contain `{target_basename}`")
}

fn read_exact_or_eof<R: Read>(reader: &mut R, buf: &mut [u8]) -> Result<bool> {
    let mut filled = 0;
    while filled < buf.len() {
        let n = reader.read(&mut buf[filled..]).context("read tar header")?;
        if n == 0 {
            if filled == 0 {
                return Ok(false);
            }
            bail!("unexpected EOF in tar archive");
        }
        filled += n;
    }
    Ok(true)
}

fn discard_bytes<R: Read>(reader: &mut R, mut count: u64) -> Result<()> {
    let mut sink = [0u8; 8192];
    while count > 0 {
        let to_read = (count as usize).min(sink.len());
        let n = reader
            .read(&mut sink[..to_read])
            .context("skip tar bytes")?;
        if n == 0 {
            bail!("unexpected EOF while skipping tar entry");
        }
        count -= n as u64;
    }
    Ok(())
}

fn tar_cstr(bytes: &[u8]) -> String {
    let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    String::from_utf8_lossy(&bytes[..end]).into_owned()
}

fn parse_tar_octal(field: &[u8]) -> Option<u64> {
    let text = tar_cstr(field);
    let trimmed = text.trim_matches(|c: char| c.is_ascii_whitespace() || c == '\0');
    if trimmed.is_empty() {
        return Some(0);
    }
    u64::from_str_radix(trimmed, 8).ok()
}

fn parse_pax_path(data: &[u8]) -> Option<String> {
    let text = std::str::from_utf8(data).ok()?;
    for line in text.lines() {
        let (_, kv) = line.split_once(' ')?;
        if let Some(path) = kv.strip_prefix("path=") {
            return Some(path.to_string());
        }
    }
    None
}

/// Spawns the freshly updated binary/bundle after GPUI and `profile.lock` have
/// both been shut down cleanly.
pub fn spawn_relaunch(request: &RestartRequest) -> io::Result<()> {
    match request {
        #[cfg(windows)]
        RestartRequest::WindowsStaged { staged, relaunch } => {
            let mut helper = std::process::Command::new(staged);
            helper.arg(INSTALL_ARG);
            if *relaunch {
                helper.arg(RELAUNCH_ARG);
            }
            helper.spawn()?;
            Ok(())
        }
        RestartRequest::Binary(path) => {
            std::process::Command::new(path).arg(RELAUNCH_ARG).spawn()?;
            Ok(())
        }
        RestartRequest::MacAppBundle(app_bundle) => {
            #[cfg(target_os = "macos")]
            {
                std::process::Command::new("/usr/bin/open")
                    .arg("-n")
                    .arg(app_bundle)
                    .arg("--args")
                    .arg(RELAUNCH_ARG)
                    .spawn()?;
                Ok(())
            }
            #[cfg(not(target_os = "macos"))]
            {
                let _ = app_bundle;
                Err(io::Error::new(
                    io::ErrorKind::Unsupported,
                    "macOS bundle relaunch is only supported on macOS",
                ))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::Compression;
    use flate2::write::GzEncoder;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    #[test]
    fn semver_parsing_and_ordering() {
        let v040 = SemVer::parse("0.4.0").unwrap();
        let v041 = SemVer::parse("v0.4.1").unwrap();
        let v050_rc1 = SemVer::parse("v0.5.0-rc.1").unwrap();
        let v050_rc2 = SemVer::parse("v0.5.0-rc.2").unwrap();
        let v050 = SemVer::parse("v0.5.0").unwrap();
        let v050_build = SemVer::parse("V0.5.0+20261226").unwrap();

        assert!(v041 > v040);
        assert!(v050_rc1 > v041);
        assert!(v050_rc2 > v050_rc1);
        assert!(v050 > v050_rc2);
        assert_eq!(v050, v050_build);
        assert_eq!(v050.display_clean(), "0.5.0");
        assert!(SemVer::parse("not-a-version").is_none());
        assert!(SemVer::parse("0.5").is_none());
    }

    #[test]
    fn host_allowlist_blocks_untrusted_and_plain_http() {
        let ok = |s: &str| is_allowed_update_url(&reqwest::Url::parse(s).unwrap(), false);
        assert!(ok(
            "https://api.github.com/repos/ostaver/utter-harness/releases/latest"
        ));
        assert!(ok(
            "https://github.com/ostaver/utter-harness/releases/download/v0.5.0/app.zip"
        ));
        assert!(ok(
            "https://objects.githubusercontent.com/github-production-release-asset/foo"
        ));
        assert!(ok("https://release-assets.githubusercontent.com/file"));

        assert!(!ok("http://github.com/ostaver/utter-harness/releases"));
        assert!(!ok("https://evil.example.com/app.zip"));
        assert!(!ok("https://github.com.evil.com/app.zip"));
        assert!(!ok("https://user:pass@github.com/app.zip"));
        assert!(!ok("http://127.0.0.1:8080/releases"));
        assert!(is_allowed_update_url(
            &reqwest::Url::parse("http://127.0.0.1:8080/releases").unwrap(),
            true
        ));
    }

    #[test]
    fn platform_asset_selection_matches_windows_macos_and_linux() {
        let assets = vec![
            GitHubAsset {
                name: "Utter-Harness-0.5.0-windows-x86_64.zip".into(),
                browser_download_url: "https://github.com/ostaver/utter-harness/releases/download/v0.5.0/Utter-Harness-0.5.0-windows-x86_64.zip".into(),
                size: 100,
            },
            GitHubAsset {
                name: "Utter-Harness-0.5.0-windows-x86_64-SHA256SUMS.txt".into(),
                browser_download_url: "https://github.com/ostaver/utter-harness/releases/download/v0.5.0/Utter-Harness-0.5.0-windows-x86_64-SHA256SUMS.txt".into(),
                size: 10,
            },
            GitHubAsset {
                name: "Utter-Harness-0.5.0-macos-universal.zip".into(),
                browser_download_url: "https://github.com/ostaver/utter-harness/releases/download/v0.5.0/Utter-Harness-0.5.0-macos-universal.zip".into(),
                size: 200,
            },
            GitHubAsset {
                name: "Utter-Harness-0.5.0-macos-universal-SHA256SUMS.txt".into(),
                browser_download_url: "https://github.com/ostaver/utter-harness/releases/download/v0.5.0/Utter-Harness-0.5.0-macos-universal-SHA256SUMS.txt".into(),
                size: 10,
            },
            GitHubAsset {
                name: "Utter-Harness-0.5.0-linux-x86_64.tar.gz".into(),
                browser_download_url: "https://github.com/ostaver/utter-harness/releases/download/v0.5.0/Utter-Harness-0.5.0-linux-x86_64.tar.gz".into(),
                size: 150,
            },
            GitHubAsset {
                name: "Utter-Harness-0.5.0-linux-x86_64-SHA256SUMS.txt".into(),
                browser_download_url: "https://github.com/ostaver/utter-harness/releases/download/v0.5.0/Utter-Harness-0.5.0-linux-x86_64-SHA256SUMS.txt".into(),
                size: 10,
            },
        ];

        let win = select_platform_assets(&assets, "windows", "x86_64", false).unwrap();
        assert_eq!(win.archive_name, "Utter-Harness-0.5.0-windows-x86_64.zip");
        assert_eq!(
            win.checksums_name,
            "Utter-Harness-0.5.0-windows-x86_64-SHA256SUMS.txt"
        );

        let mac = select_platform_assets(&assets, "macos", "aarch64", false).unwrap();
        assert_eq!(mac.archive_name, "Utter-Harness-0.5.0-macos-universal.zip");

        let lin = select_platform_assets(&assets, "linux", "x86_64", false).unwrap();
        assert_eq!(lin.archive_name, "Utter-Harness-0.5.0-linux-x86_64.tar.gz");

        assert!(select_platform_assets(&assets, "freebsd", "x86_64", false).is_none());
    }

    #[test]
    fn sha256sums_parser_handles_standard_and_binary_mode_lines() {
        let digest = "a".repeat(64);
        let sums = format!(
            "# comment\n{digest}  Utter-Harness-0.5.0-windows-x86_64.zip\n{other} *./Utter-Harness-0.5.0-macos-universal.dmg\n",
            other = "B".repeat(64)
        );
        assert_eq!(
            parse_sha256_for_asset(&sums, "Utter-Harness-0.5.0-windows-x86_64.zip"),
            Some(digest)
        );
        assert_eq!(
            parse_sha256_for_asset(&sums, "Utter-Harness-0.5.0-macos-universal.dmg"),
            Some("b".repeat(64))
        );
        assert_eq!(parse_sha256_for_asset(&sums, "missing.zip"), None);
    }

    #[test]
    fn cargo_dev_build_and_macos_bundle_detection() {
        let dir =
            std::env::temp_dir().join(format!("utter-updater-dev-{}", Uuid::new_v4().simple()));
        let target_debug = dir.join("target").join("debug");
        fs::create_dir_all(&target_debug).unwrap();
        fs::write(
            dir.join("Cargo.toml"),
            "[package]\nname = \"utter-harness\"",
        )
        .unwrap();
        let dev_exe = target_debug.join("utter-harness.exe");
        fs::write(&dev_exe, b"bin").unwrap();

        assert_eq!(
            detect_install_support_for_path(&dev_exe, "windows", true, false),
            InstallSupport::DevBuild
        );

        let portable = dir.join("portable");
        fs::create_dir_all(&portable).unwrap();
        let prod_exe = portable.join("Utter Harness.exe");
        fs::write(&prod_exe, b"bin").unwrap();
        assert_eq!(
            detect_install_support_for_path(&prod_exe, "windows", true, false),
            InstallSupport::Supported(InstallTarget::WindowsExe {
                exe_path: prod_exe.clone()
            })
        );

        for (official, debug) in [(false, false), (true, true), (false, true)] {
            assert_eq!(
                detect_install_support_for_path(&prod_exe, "windows", official, debug),
                InstallSupport::DevBuild
            );
        }

        let bundle_exe = Path::new("/Applications/Utter Harness.app/Contents/MacOS/utter-harness");
        assert_eq!(
            enclosing_macos_app_bundle(bundle_exe),
            Some(PathBuf::from("/Applications/Utter Harness.app"))
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn windows_zip_swap_preserves_unmanaged_sibling() {
        let dir = std::env::temp_dir().join(format!("utter-win-swap-{}", Uuid::new_v4().simple()));
        fs::create_dir_all(&dir).unwrap();
        let exe_path = dir.join("Utter Harness.exe");
        let sibling = dir.join("Utter Harness.exe.utter-old");
        fs::write(&sibling, b"unmanaged").unwrap();
        fs::write(&exe_path, b"old-binary-v0.4.0").unwrap();

        let zip_path = dir.join("update.zip");
        {
            let f = File::create(&zip_path).unwrap();
            let mut zip = zip::ZipWriter::new(f);
            let opts = zip::write::SimpleFileOptions::default();
            zip.start_file("Utter-Harness-0.5.0-windows-x86_64/Utter Harness.exe", opts)
                .unwrap();
            zip.write_all(b"new-binary-v0.5.0").unwrap();
            zip.finish().unwrap();
        }

        let restart = install_windows_zip(&zip_path, &exe_path).unwrap();
        #[cfg(windows)]
        {
            let RestartRequest::WindowsStaged { staged, .. } = restart else {
                panic!("expected staged update");
            };
            assert_eq!(fs::read(&exe_path).unwrap(), b"old-binary-v0.4.0");
            finish_windows_update(&staged, false).unwrap();
        }
        #[cfg(not(windows))]
        assert_eq!(restart, RestartRequest::Binary(exe_path.clone()));
        assert_eq!(fs::read(&exe_path).unwrap(), b"new-binary-v0.5.0");
        assert_eq!(fs::read(sibling).unwrap(), b"unmanaged");

        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(windows)]
    #[test]
    fn atomic_replace_keeps_live_image_and_leaves_target_on_failure() {
        use std::process::{Command, Stdio};
        let dir = std::env::temp_dir().join(Uuid::new_v4().to_string());
        fs::create_dir(&dir).unwrap();
        let _guard = TempDirGuard(dir.clone());
        let installed = dir.join("running.exe");
        let stage = dir.join(format!(".utter-update-{}", Uuid::new_v4().simple()));
        fs::create_dir(&stage).unwrap();
        let staged = stage.join("running.exe");
        fs::copy(std::env::current_exe().unwrap(), &installed).unwrap();
        let mut child = Command::new(&installed)
            .args(["--exact", "updater::tests::hold_running_image", "--ignored"])
            .stdin(Stdio::piped())
            .spawn()
            .unwrap();
        fs::write(&staged, b"new image").unwrap();
        assert!(child.try_wait().unwrap().is_none());
        let finish = staged.clone();
        let worker = std::thread::spawn(move || finish_windows_update(&finish, false));
        std::thread::sleep(Duration::from_millis(150));
        assert_eq!(
            fs::metadata(&installed).unwrap().len(),
            fs::metadata(std::env::current_exe().unwrap())
                .unwrap()
                .len()
        );
        drop(child.stdin.take());
        assert!(child.wait().unwrap().success());
        worker.join().unwrap().unwrap();
        assert_eq!(fs::read(&installed).unwrap(), b"new image");
        assert!(finish_windows_update(&staged, false).is_err());
        assert_eq!(fs::read(installed).unwrap(), b"new image");
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "subprocess fixture for the live image replacement test"]
    fn hold_running_image() {
        let _ = io::stdin().read(&mut [0]);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn bundle_swap_exchanges_nonempty_directories_or_leaves_both_intact() {
        let dir = std::env::temp_dir().join(Uuid::new_v4().to_string());
        fs::create_dir(&dir).unwrap();
        let _guard = TempDirGuard(dir.clone());
        let installed = dir.join("Utter.app");
        let staged = dir.join("next.app");
        fs::create_dir(&installed).unwrap();
        fs::write(installed.join("binary"), b"old").unwrap();
        assert!(swap_app_bundles(&staged, &installed).is_err());
        assert_eq!(fs::read(installed.join("binary")).unwrap(), b"old");
        fs::create_dir(&staged).unwrap();
        fs::write(staged.join("binary"), b"new").unwrap();
        swap_app_bundles(&staged, &installed).unwrap();
        assert_eq!(fs::read(installed.join("binary")).unwrap(), b"new");
        assert_eq!(fs::read(staged.join("binary")).unwrap(), b"old");
    }

    #[test]
    fn linux_tar_gz_extractor_replaces_binary() {
        let dir = std::env::temp_dir().join(format!("utter-tar-swap-{}", Uuid::new_v4().simple()));
        fs::create_dir_all(&dir).unwrap();
        let exe_path = dir.join("utter-harness");
        fs::write(&exe_path, b"old-linux-bin").unwrap();

        let tar_gz_path = dir.join("Utter-Harness-0.5.0-linux-x86_64.tar.gz");
        let payload = b"new-linux-bin-v0.5.0";
        {
            let f = File::create(&tar_gz_path).unwrap();
            let mut gz = GzEncoder::new(f, Compression::default());
            let mut header = [0u8; 512];
            let name = b"Utter-Harness-0.5.0-linux-x86_64/utter-harness";
            header[..name.len()].copy_from_slice(name);
            let size_oct = format!("{:011o}\0", payload.len());
            header[124..136].copy_from_slice(size_oct.as_bytes());
            header[156] = b'0';
            header[257..263].copy_from_slice(b"ustar\0");
            gz.write_all(&header).unwrap();
            gz.write_all(payload).unwrap();
            let pad = 512 - (payload.len() % 512);
            gz.write_all(&vec![0u8; pad]).unwrap();
            gz.write_all(&[0u8; 1024]).unwrap();
            gz.finish().unwrap();
        }

        let restart = install_unix_binary(&tar_gz_path, &exe_path).unwrap();
        assert_eq!(restart, RestartRequest::Binary(exe_path.clone()));
        assert_eq!(fs::read(&exe_path).unwrap(), payload);

        let _ = fs::remove_dir_all(&dir);
    }

    async fn spawn_fixture_server(
        routes: Vec<(String, String, Vec<u8>)>,
    ) -> (std::net::SocketAddr, tokio::task::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let handle = tokio::spawn(async move {
            for _ in 0..routes.len() + 2 {
                let Ok((mut sock, _)) = listener.accept().await else {
                    break;
                };
                let mut req_buf = [0u8; 4096];
                let n = sock.read(&mut req_buf).await.unwrap_or(0);
                let req_str = String::from_utf8_lossy(&req_buf[..n]);
                let path = req_str
                    .lines()
                    .next()
                    .and_then(|l| l.split_whitespace().nth(1))
                    .unwrap_or("/");
                if let Some((_, content_type, body)) = routes.iter().find(|(p, _, _)| p == path) {
                    let header = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    );
                    let _ = sock.write_all(header.as_bytes()).await;
                    let _ = sock.write_all(body).await;
                } else {
                    let _ = sock
                        .write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                        .await;
                }
            }
        });
        (addr, handle)
    }

    #[tokio::test]
    async fn end_to_end_check_download_verify_and_reject_tampered_checksum() {
        let dir = std::env::temp_dir().join(format!("utter-e2e-upd-{}", Uuid::new_v4().simple()));
        fs::create_dir_all(&dir).unwrap();
        let exe_path = dir.join("Utter Harness.exe");
        fs::write(&exe_path, b"old-exe").unwrap();

        let mut zip_bytes = Vec::new();
        {
            let cursor = std::io::Cursor::new(&mut zip_bytes);
            let mut zip = zip::ZipWriter::new(cursor);
            let opts = zip::write::SimpleFileOptions::default();
            zip.start_file("Utter-Harness-0.5.0-windows-x86_64/Utter Harness.exe", opts)
                .unwrap();
            zip.write_all(b"fresh-exe-v0.5.0").unwrap();
            zip.finish().unwrap();
        }
        let valid_sha = hex_lower(&Sha256::digest(&zip_bytes));
        let archive_name = "Utter-Harness-0.5.0-windows-x86_64.zip";
        let sums_name = "Utter-Harness-0.5.0-windows-x86_64-SHA256SUMS.txt";
        let valid_sums = format!("{valid_sha}  {archive_name}\n").into_bytes();
        let bad_sums = format!("{}  {archive_name}\n", "0".repeat(64)).into_bytes();

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        drop(listener);
        let _ = addr;

        // Spawn server with valid + tampered checksum routes.
        let (addr, server) = spawn_fixture_server(vec![
            (
                "/archive.zip".into(),
                "application/zip".into(),
                zip_bytes.clone(),
            ),
            ("/good.txt".into(), "text/plain".into(), valid_sums.clone()),
            ("/bad.txt".into(), "text/plain".into(), bad_sums.clone()),
        ])
        .await;

        // 1. Tampered checksum MUST fail without modifying exe_path.
        let bad_assets = ReleaseAssetPair {
            archive_name: archive_name.into(),
            archive_url: format!("http://{addr}/archive.zip"),
            archive_size: zip_bytes.len() as u64,
            checksums_name: sums_name.into(),
            checksums_url: format!("http://{addr}/bad.txt"),
        };
        let (tx, rx) = flume::unbounded();
        let cancel = Arc::new(AtomicBool::new(false));
        download_and_install_inner(
            bad_assets,
            InstallTarget::WindowsExe {
                exe_path: exe_path.clone(),
            },
            cancel.clone(),
            tx,
            true,
        )
        .await;
        let events: Vec<_> = rx.drain().collect();
        assert!(
            events
                .iter()
                .any(|e| matches!(e, UpdateProgress::Failed(msg) if msg.contains("checksum")))
        );
        assert_eq!(fs::read(&exe_path).unwrap(), b"old-exe");

        // 2. Valid checksum MUST verify and swap exe_path.
        let good_assets = ReleaseAssetPair {
            archive_name: archive_name.into(),
            archive_url: format!("http://{addr}/archive.zip"),
            archive_size: zip_bytes.len() as u64,
            checksums_name: sums_name.into(),
            checksums_url: format!("http://{addr}/good.txt"),
        };
        let (tx2, rx2) = flume::unbounded();
        download_and_install_inner(
            good_assets,
            InstallTarget::WindowsExe {
                exe_path: exe_path.clone(),
            },
            cancel,
            tx2,
            true,
        )
        .await;
        let events2: Vec<_> = rx2.drain().collect();
        assert!(
            events2
                .iter()
                .any(|e| matches!(e, UpdateProgress::ReadyToRestart(_)))
        );
        #[cfg(windows)]
        {
            let staged = events2
                .iter()
                .find_map(|event| match event {
                    UpdateProgress::ReadyToRestart(RestartRequest::WindowsStaged {
                        staged,
                        ..
                    }) => Some(staged),
                    _ => None,
                })
                .unwrap();
            assert_eq!(fs::read(&exe_path).unwrap(), b"old-exe");
            finish_windows_update(staged, false).unwrap();
        }
        assert_eq!(fs::read(&exe_path).unwrap(), b"fresh-exe-v0.5.0");

        server.abort();

        // 3. Release check API test against loopback fixture.
        let release_json = serde_json::json!({
            "tag_name": "v0.5.0",
            "html_url": "https://github.com/ostaver/utter-harness/releases/tag/v0.5.0",
            "body": "## Highlights\n- Faster startup and built-in updater\n",
            "draft": false,
            "prerelease": false,
            "assets": [
                {
                    "name": archive_name,
                    "browser_download_url": "https://github.com/ostaver/utter-harness/releases/download/v0.5.0/Utter-Harness-0.5.0-windows-x86_64.zip",
                    "size": 1024
                },
                {
                    "name": sums_name,
                    "browser_download_url": "https://github.com/ostaver/utter-harness/releases/download/v0.5.0/Utter-Harness-0.5.0-windows-x86_64-SHA256SUMS.txt",
                    "size": 128
                }
            ]
        });
        let (api_addr, api_server) = spawn_fixture_server(vec![(
            "/latest".into(),
            "application/json".into(),
            serde_json::to_vec(&release_json).unwrap(),
        )])
        .await;

        let outcome = check_for_updates_from(
            &format!("http://{api_addr}/latest"),
            "0.4.0",
            "windows",
            "x86_64",
            InstallSupport::Supported(InstallTarget::WindowsExe {
                exe_path: exe_path.clone(),
            }),
            true,
        )
        .await
        .unwrap();
        match outcome {
            UpdateCheckOutcome::Available { release, .. } => {
                assert_eq!(release.version, "0.5.0");
                assert_eq!(
                    release.notes_excerpt.as_deref(),
                    Some("Faster startup and built-in updater")
                );
                assert!(release.assets.is_some());
            }
            other => panic!("expected Available, got {other:?}"),
        }

        let up_to_date = check_for_updates_from(
            &format!("http://{api_addr}/latest"),
            "0.5.0",
            "windows",
            "x86_64",
            InstallSupport::DevBuild,
            true,
        )
        .await
        .unwrap();
        assert!(matches!(up_to_date, UpdateCheckOutcome::UpToDate { .. }));

        api_server.abort();
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn development_build_detection_requires_official_release_outside_target() {
        let installed_win = Path::new(r"C:\Program Files\Utter Harness\Utter Harness.exe");
        let installed_mac =
            Path::new("/Applications/Utter Harness.app/Contents/MacOS/utter-harness");

        // Debug builds are always development builds, even if marked official.
        assert!(is_development_build_for(true, true, Some(installed_win)));
        // Unofficial release builds are development builds regardless of location.
        assert!(is_development_build_for(false, false, Some(installed_win)));
        assert!(is_development_build_for(false, false, Some(installed_mac)));
        assert!(is_development_build_for(false, false, None));

        // Official release builds running inside a Cargo `target/` dir remain dev builds.
        let repo_root =
            std::env::temp_dir().join(format!("utter-dev-detect-{}", Uuid::new_v4().simple()));
        let target_release = repo_root.join("target").join("release");
        fs::create_dir_all(&target_release).unwrap();
        fs::write(
            repo_root.join("Cargo.toml"),
            "[package]\nname = \"utter-harness\"\n",
        )
        .unwrap();
        let target_exe = target_release.join("utter-harness.exe");
        assert!(is_development_build_for(true, false, Some(&target_exe)));
        let _ = fs::remove_dir_all(&repo_root);

        // Official release builds installed outside `target/` are not dev builds.
        assert!(!is_development_build_for(true, false, Some(installed_win)));
        assert!(!is_development_build_for(true, false, Some(installed_mac)));
        assert!(!is_development_build_for(true, false, None));
    }
}
