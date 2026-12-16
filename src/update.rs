//! Self-update (`zero-sail update` and the GUI's update banner).
//!
//! The launcher is a single portable exe, so updating means replacing that
//! exe with the one from the repo's GitHub release:
//!
//! 1. query `https://api.github.com/repos/<repo>/releases` (pre-releases
//!    included by default - the project's only release so far is one),
//! 2. pick the newest tag by a small semver-ish comparator
//!    (`0.1.0-pre.2` < `0.1.0-pre.10` < `0.1.0`; a pre-release is older
//!    than its release),
//! 3. download `zerosail-<ver>-windows-x86_64.zip` (or the legacy
//!    `zero-sail-<ver>-windows-x86_64.zip`) and `SHA256SUMS.txt`,
//!    verify the zip's SHA-256 against the sums file (and, once
//!    maintainer keys are pinned - see `src/signing.rs` - first verify
//!    the detached `SHA256SUMS.txt.minisig` signature over the sums
//!    bytes, fail-closed), extract `zerosail.exe` (or the legacy
//!    `zero-sail.exe`), and
//! 4. swap it in: rename the running exe to `<name>.old`, put the new
//!    exe at the original path.
//!
//! **Relaunch choice:** after a successful swap the CLI does *not* spawn
//! the new exe - it exits and tells the user to relaunch. That is the
//! simplest safe option: the old process may still own a GUI window, a
//! QEMU child or an adb session, and a fresh exe spawned from a dying
//! parent would inherit none of that state cleanly. The next start picks
//! up the new binary, and the `.old` backup is removed by the following
//! update.
//!
//! Only the install directory and the system temp directory are written:
//! the staged exe lands beside the installed exe (same volume, so the
//! final rename is atomic) and downloads stay in memory. A checksum
//! mismatch aborts before anything on disk is touched.
//!
//! Networking lives behind [`ReleaseSource`] so the whole flow is
//! testable without GitHub: tests inject releases and asset bytes, build
//! zip/sums fixtures in memory, and swap fake exes in a temp directory.

use std::cmp::Ordering;
use std::fmt;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;

use serde::Deserialize;

use crate::hashing::sha256_hex;
use crate::signing::{self, SignatureOutcome};

/// GitHub repository the launcher updates from.
pub const DEFAULT_REPO: &str = "Benthic-Systems/ZEROSAIL";

/// The legacy shipped exe name.
pub const LEGACY_EXE_NAME: &str = "zero-sail.exe";

/// The canonical exe name new releases ship beside the legacy one.
pub const CANONICAL_EXE_NAME: &str = "zerosail.exe";

/// The version this exe was built as (`Cargo.toml`).
pub const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");

/// User agent GitHub's API requires on every request.
fn user_agent() -> String {
    format!("zero-sail/{CURRENT_VERSION}")
}

/// Hard caps for update downloads and decompression (P2-02): the
/// releases JSON and every asset are read through a `take(limit + 1)`
/// stream counter, so a hostile or broken endpoint can never buffer
/// unbounded bytes in memory. These are memory-safety limits only —
/// authenticity comes from the signature check in `src/signing.rs`
/// (once keys are pinned). `MAX_ZIP_ENTRY_BYTES` bounds the inflated
/// `zero-sail.exe`.
const MAX_RELEASES_BYTES: u64 = 4 * 1024 * 1024;
const MAX_ASSET_BYTES: u64 = 64 * 1024 * 1024;
const MAX_ASSET_UNKNOWN_BYTES: u64 = 16 * 1024 * 1024;
const MAX_ZIP_ENTRY_BYTES: usize = 64 * 1024 * 1024;

/// Effective download limit for one asset: its claimed size when the
/// release pins one (refusing implausible claims outright), else a
/// fixed ceiling for unpinned assets.
fn asset_download_limit(asset_size: u64) -> Result<u64, String> {
    if asset_size == 0 {
        Ok(MAX_ASSET_UNKNOWN_BYTES)
    } else if asset_size > MAX_ASSET_BYTES {
        Err(format!(
            "claimed asset size {asset_size} exceeds the {MAX_ASSET_BYTES}-byte download limit"
        ))
    } else {
        Ok(asset_size)
    }
}

/// The running exe's version, parsed (a `Cargo.toml` version is always
/// valid semver-ish).
pub fn current_version() -> Version {
    Version::parse(CURRENT_VERSION).expect("CARGO_PKG_VERSION parses as a version")
}

// ---------------------------------------------------------------------
// Version comparison
// ---------------------------------------------------------------------

/// One dot-separated pre-release identifier: numeric (`1`, `10`) or
/// alphanumeric (`pre`, `rc1`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PreIdent {
    Numeric(u64),
    Alpha(String),
}

impl Ord for PreIdent {
    fn cmp(&self, other: &Self) -> Ordering {
        match (self, other) {
            (Self::Numeric(a), Self::Numeric(b)) => a.cmp(b),
            // Semver: numeric identifiers sort before alphanumeric ones.
            (Self::Numeric(_), Self::Alpha(_)) => Ordering::Less,
            (Self::Alpha(_), Self::Numeric(_)) => Ordering::Greater,
            (Self::Alpha(a), Self::Alpha(b)) => a.cmp(b),
        }
    }
}

impl PartialOrd for PreIdent {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// Small semver-ish version: `major.minor.patch` optionally followed by
/// `-<pre-release>` identifiers. Build metadata (`+...`) is ignored.
/// Missing minor/patch parts default to 0 (`v1` == `1.0.0`), and a
/// leading `v` is accepted (GitHub tags are `v0.1.0-pre.1`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Version {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
    pub pre: Vec<PreIdent>,
}

impl Version {
    pub fn parse(raw: &str) -> Option<Self> {
        let s = raw.trim();
        let s = s
            .strip_prefix('v')
            .or_else(|| s.strip_prefix('V'))
            .unwrap_or(s);
        // Build metadata never participates in ordering.
        let s = s.split('+').next().unwrap_or(s);
        let (core, pre) = match s.split_once('-') {
            Some((core, pre)) => (core, Some(pre)),
            None => (s, None),
        };
        let mut parts = core.split('.');
        let major = parts.next()?.parse().ok()?;
        let minor = parts.next().unwrap_or("0").parse().ok()?;
        let patch = parts.next().unwrap_or("0").parse().ok()?;
        if parts.next().is_some() {
            return None;
        }
        let pre = match pre {
            Some(p) if !p.is_empty() => p
                .split('.')
                .map(|id| match id.parse::<u64>() {
                    Ok(n) => PreIdent::Numeric(n),
                    Err(_) => PreIdent::Alpha(id.to_string()),
                })
                .collect(),
            _ => Vec::new(),
        };
        Some(Self {
            major,
            minor,
            patch,
            pre,
        })
    }
}

impl Ord for Version {
    fn cmp(&self, other: &Self) -> Ordering {
        self.major
            .cmp(&other.major)
            .then_with(|| self.minor.cmp(&other.minor))
            .then_with(|| self.patch.cmp(&other.patch))
            .then_with(|| match (self.pre.is_empty(), other.pre.is_empty()) {
                // A release sorts after any of its pre-releases.
                (true, true) => Ordering::Equal,
                (true, false) => Ordering::Greater,
                (false, true) => Ordering::Less,
                (false, false) => self.pre.cmp(&other.pre),
            })
    }
}

impl PartialOrd for Version {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)?;
        for (i, id) in self.pre.iter().enumerate() {
            write!(
                f,
                "{}{}",
                if i == 0 { "-" } else { "." },
                match id {
                    PreIdent::Numeric(n) => n.to_string(),
                    PreIdent::Alpha(s) => s.clone(),
                }
            )?;
        }
        Ok(())
    }
}

// ---------------------------------------------------------------------
// GitHub release model
// ---------------------------------------------------------------------

#[derive(Debug, Clone, Deserialize)]
pub struct Asset {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub browser_download_url: String,
    #[serde(default)]
    pub size: u64,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Release {
    #[serde(default)]
    pub tag_name: String,
    #[serde(default)]
    pub draft: bool,
    #[serde(default)]
    pub prerelease: bool,
    #[serde(default)]
    pub assets: Vec<Asset>,
}

impl Release {
    pub fn version(&self) -> Option<Version> {
        Version::parse(&self.tag_name)
    }
}

/// Newest non-draft release by version. Pre-releases are included only
/// when `include_prereleases` is set (the CLI/GUI default: the project
/// has no stable release yet).
pub fn latest_release(releases: &[Release], include_prereleases: bool) -> Option<&Release> {
    releases
        .iter()
        .filter(|r| !r.draft)
        .filter(|r| include_prereleases || !r.prerelease)
        .filter_map(|r| r.version().map(|v| (v, r)))
        .max_by(|(a, _), (b, _)| a.cmp(b))
        .map(|(_, r)| r)
}

/// Release-asset name prefixes in selection-preference order: the
/// canonical `zerosail-` name first, then the legacy `zero-sail-` name.
/// Release CI publishes both during the rename transition, so selection
/// must prefer one explicitly rather than depend on the order the
/// GitHub API happens to list assets in.
const ASSET_NAME_PREFIXES: [&str; 2] = ["zerosail-", "zero-sail-"];

/// Find the release asset named `<prefix><version><suffix>` for the
/// first matching prefix in [`ASSET_NAME_PREFIXES`].
fn asset_with_suffix<'a>(release: &'a Release, suffix: &str) -> Option<&'a Asset> {
    ASSET_NAME_PREFIXES.iter().find_map(|prefix| {
        release
            .assets
            .iter()
            .find(|a| a.name.starts_with(prefix) && a.name.ends_with(suffix))
    })
}

/// The Windows x86_64 zip asset (`zerosail-<ver>-windows-x86_64.zip`,
/// or the legacy `zero-sail-<ver>-windows-x86_64.zip`). The canonical
/// `zerosail-` asset is preferred when both names are published.
pub fn windows_zip_asset(release: &Release) -> Option<&Asset> {
    asset_with_suffix(release, "-windows-x86_64.zip")
}

/// The experimental Linux x86_64 tarball asset
/// (`zerosail-<ver>-linux-x86_64.tar.gz`, or the legacy
/// `zero-sail-<ver>-linux-x86_64.tar.gz`; the canonical name wins when
/// both are published).
pub fn linux_tar_asset(release: &Release) -> Option<&Asset> {
    asset_with_suffix(release, "-linux-x86_64.tar.gz")
}

/// The experimental macOS aarch64 tarball asset
/// (`zerosail-<ver>-macos-aarch64.tar.gz`, or the legacy
/// `zero-sail-<ver>-macos-aarch64.tar.gz`; release CI builds it on the
/// arm64 `macos-latest` runner, and the canonical name wins when both
/// are published).
pub fn macos_tar_asset(release: &Release) -> Option<&Asset> {
    asset_with_suffix(release, "-macos-aarch64.tar.gz")
}

/// The download asset for a host OS (`std::env::consts::OS` values:
/// `"windows"`, `"linux"`, `"macos"`). Unknown hosts get `None` — never
/// another platform's asset. Used by the update flow's download step
/// and by `--check` reporting only; the extract/swap path stays
/// Windows-only (see [`perform_update`] and `run_update`).
pub fn platform_asset<'a>(release: &'a Release, os: &str) -> Option<&'a Asset> {
    match os {
        "windows" => windows_zip_asset(release),
        "linux" => linux_tar_asset(release),
        "macos" => macos_tar_asset(release),
        _ => None,
    }
}

/// The checksum manifest asset.
pub fn sums_asset(release: &Release) -> Option<&Asset> {
    release.assets.iter().find(|a| a.name == "SHA256SUMS.txt")
}

/// The detached minisign signature asset for the checksum manifest
/// (`SHA256SUMS.txt.minisig`, uploaded by the maintainer after CI
/// publishes the sums — never by CI itself; see `src/signing.rs`).
pub fn sums_signature_asset(release: &Release) -> Option<&Asset> {
    release
        .assets
        .iter()
        .find(|a| a.name == signing::SUMS_SIGNATURE_ASSET)
}

/// Hosts allowed to serve release assets. `browser_download_url` from
/// the GitHub release API uses `github.com`; GitHub's release-asset CDN
/// hosts are allowed too in case an API response points at one
/// directly. Matching is by exact host, so look-alikes such as
/// `github.com.example.net` are rejected.
const ALLOWED_ASSET_HOSTS: [&str; 3] = [
    "github.com",
    "objects.githubusercontent.com",
    "github-releases.githubusercontent.com",
];

/// Validate a release asset download URL before any HTTP request.
///
/// Asset URLs come from release metadata, which is not a trust anchor.
/// This rejects plaintext `http://`, URLs with no host, embedded user
/// info, non-`https` schemes, and any host outside [`ALLOWED_ASSET_HOSTS`]
/// (including `github.com.evil.example` style look-alikes). Errors carry
/// the rejected URL so the caller can report it clearly.
pub fn validate_asset_url(url: &str) -> Result<(), String> {
    let lower = url.to_ascii_lowercase();
    if !lower.starts_with("https://") {
        return Err(format!(
            "refusing asset URL '{url}': only https:// downloads are allowed"
        ));
    }
    let after_scheme = &url["https://".len()..];
    let authority = after_scheme.split(['/', '?', '#']).next().unwrap_or("");
    if authority.is_empty() {
        return Err(format!("refusing asset URL '{url}': missing host"));
    }
    // User info (`user@host`) is never needed for a release asset and
    // would make the host check ambiguous, so reject it outright.
    if authority.contains('@') {
        return Err(format!(
            "refusing asset URL '{url}': user info is not allowed"
        ));
    }
    // Strip an optional numeric port to compare the bare host. A
    // non-numeric suffix stays part of the host and fails the allowlist.
    let host = match authority.rsplit_once(':') {
        Some((h, port)) if !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit()) => h,
        _ => authority,
    };
    let host_lower = host.to_ascii_lowercase();
    if !ALLOWED_ASSET_HOSTS.contains(&host_lower.as_str()) {
        return Err(format!(
            "refusing asset URL '{url}': host '{host}' is not an allowed GitHub release host"
        ));
    }
    Ok(())
}

// ---------------------------------------------------------------------
// Release source (network behind a trait)
// ---------------------------------------------------------------------

/// Where releases and their asset bytes come from. The GitHub
/// implementation is the real one; tests inject a static source.
pub trait ReleaseSource {
    fn releases(&self) -> Result<Vec<Release>, String>;
    fn download(&self, asset: &Asset) -> Result<Vec<u8>, String>;
}

/// `https://api.github.com/repos/<repo>/releases` over reqwest
/// blocking + rustls, with the User-Agent GitHub requires.
pub struct GitHubReleases {
    repo: String,
    client: reqwest::blocking::Client,
}

impl GitHubReleases {
    pub fn new(repo: impl Into<String>) -> Result<Self, String> {
        let builder = reqwest::Client::builder()
            .user_agent(user_agent())
            .connect_timeout(Duration::from_secs(15))
            .timeout(Duration::from_secs(120));
        let client = reqwest::blocking::ClientBuilder::from(builder)
            .build()
            .map_err(|e| format!("cannot build the GitHub HTTP client: {e}"))?;
        Ok(Self {
            repo: repo.into(),
            client,
        })
    }
}

impl ReleaseSource for GitHubReleases {
    fn releases(&self) -> Result<Vec<Release>, String> {
        let url = format!(
            "https://api.github.com/repos/{}/releases?per_page=100",
            self.repo
        );
        let resp = self
            .client
            .get(&url)
            .header(reqwest::header::ACCEPT, "application/vnd.github+json")
            .send()
            .map_err(|e| format!("GitHub releases request failed: {e}"))?;
        let status = resp.status();
        if !status.is_success() {
            return Err(format!(
                "GitHub releases request failed: HTTP {status} ({url})"
            ));
        }
        let mut buf = Vec::new();
        resp.take(MAX_RELEASES_BYTES.saturating_add(1))
            .read_to_end(&mut buf)
            .map_err(|e| format!("cannot read the GitHub releases response: {e}"))?;
        if buf.len() as u64 > MAX_RELEASES_BYTES {
            return Err(format!(
                "GitHub releases response exceeds the {MAX_RELEASES_BYTES}-byte limit"
            ));
        }
        let text = String::from_utf8(buf)
            .map_err(|e| format!("the GitHub releases response is not UTF-8: {e}"))?;
        serde_json::from_str::<Vec<Release>>(&text)
            .map_err(|e| format!("cannot parse the GitHub releases response: {e}"))
    }

    fn download(&self, asset: &Asset) -> Result<Vec<u8>, String> {
        if asset.browser_download_url.is_empty() {
            return Err(format!("asset {} has no download URL", asset.name));
        }
        // Validate before any HTTP request: release metadata is not a
        // trust anchor, so never send a request to a URL it supplied
        // unless the scheme and host are ones we expect (F-04).
        validate_asset_url(&asset.browser_download_url)
            .map_err(|e| format!("asset {}: {e}", asset.name))?;
        // Pre-check the claimed size, then stream through a counter
        // capped at limit+1 so an over-long body is rejected while
        // reading, not after buffering all of it (P2-02).
        let limit = asset_download_limit(asset.size)
            .map_err(|e| format!("download {}: {e}", asset.name))?;
        let resp = self
            .client
            .get(&asset.browser_download_url)
            .send()
            .map_err(|e| format!("download {} failed: {e}", asset.name))?;
        let status = resp.status();
        if !status.is_success() {
            return Err(format!("download {} failed: HTTP {status}", asset.name));
        }
        let mut bytes = Vec::new();
        resp.take(limit.saturating_add(1))
            .read_to_end(&mut bytes)
            .map_err(|e| format!("download {} read failed: {e}", asset.name))?;
        if bytes.len() as u64 > limit {
            return Err(format!(
                "download {} exceeds the {limit}-byte limit",
                asset.name
            ));
        }
        if asset.size != 0 && bytes.len() as u64 != asset.size {
            return Err(format!(
                "download {} is {} bytes, expected {}",
                asset.name,
                bytes.len(),
                asset.size
            ));
        }
        Ok(bytes)
    }
}

// ---------------------------------------------------------------------
// Check / update flow
// ---------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct CheckReport {
    pub current: Version,
    pub latest: Version,
    pub update_available: bool,
    pub release: Release,
}

#[derive(Debug)]
pub enum UpdateResult {
    UpToDate {
        current: Version,
        latest: Version,
    },
    Updated {
        from: Version,
        to: Version,
        plan: SwapPlan,
    },
}

/// Query the source and compare its newest release against `current`.
pub fn check_for_update(
    source: &dyn ReleaseSource,
    current: &Version,
    include_prereleases: bool,
) -> Result<CheckReport, String> {
    let releases = source.releases()?;
    let release = latest_release(&releases, include_prereleases)
        .ok_or_else(|| "no releases found".to_string())?;
    let latest = release
        .version()
        .ok_or_else(|| format!("release tag {:?} is not a version", release.tag_name))?;
    Ok(CheckReport {
        current: current.clone(),
        update_available: latest > *current,
        latest,
        release: release.clone(),
    })
}

/// Download, verify, extract and swap in the newest release. Returns
/// `UpToDate` without touching the install when there is nothing newer;
/// any failure before the swap leaves the installed exe untouched.
///
/// Signature verification uses the keys pinned in this binary
/// (`signing::PINNED_PUBLIC_KEYS`): placeholder pins mean checksum-only
/// verification with a warning (the pre-signing behaviour); real pins
/// make a missing/invalid `SHA256SUMS.txt.minisig` a hard refusal. See
/// `src/signing.rs` for the two-phase design.
pub fn perform_update(
    source: &dyn ReleaseSource,
    current: &Version,
    include_prereleases: bool,
    install_exe: &Path,
) -> Result<UpdateResult, String> {
    perform_update_with_pins(
        source,
        current,
        include_prereleases,
        install_exe,
        &signing::PINNED_PUBLIC_KEYS,
    )
}

/// [`perform_update`] with an explicit pin set, so tests can exercise
/// the pinned (fail-closed) phase with throwaway keys instead of the
/// shipped placeholder pins.
pub(crate) fn perform_update_with_pins(
    source: &dyn ReleaseSource,
    current: &Version,
    include_prereleases: bool,
    install_exe: &Path,
    pinned_public_keys: &[&str],
) -> Result<UpdateResult, String> {
    let report = check_for_update(source, current, include_prereleases)?;
    if !report.update_available {
        return Ok(UpdateResult::UpToDate {
            current: report.current,
            latest: report.latest,
        });
    }
    // Download step: resolve this host's asset through the
    // `platform_asset` dispatcher. The verify/extract/swap steps below
    // understand only the Windows zip, and `run_update` refuses
    // self-update off-Windows before reaching here, so: on Windows the
    // dispatcher yields the zip (identical to `windows_zip_asset`);
    // off-Windows a platform tarball gets a download-manually error
    // instead of a silent wrong-asset swap; off-Windows with no
    // platform asset the historic windows-zip selection is kept so
    // direct/test callers are unchanged.
    let os = std::env::consts::OS;
    let platform = platform_asset(&report.release, os);
    if os != "windows" {
        if let Some(asset) = platform {
            return Err(format!(
                "release {}: self-update is only supported on Windows; \
                 download {} manually from the release page and replace \
                 the binary yourself",
                report.release.tag_name, asset.name
            ));
        }
    }
    let zip_asset = if os == "windows" {
        platform
    } else {
        windows_zip_asset(&report.release)
    }
    .ok_or_else(|| {
        format!(
            "release {} has no zerosail-*- or zero-sail-*-windows-x86_64.zip asset",
            report.release.tag_name
        )
    })?;
    let sums_asset = sums_asset(&report.release).ok_or_else(|| {
        format!(
            "release {} has no SHA256SUMS.txt asset",
            report.release.tag_name
        )
    })?;

    let sums = source.download(sums_asset)?;
    // Authenticate the sums before trusting any digest in them: once
    // real keys are pinned, the detached .minisig sibling asset must
    // verify over these exact bytes, fail-closed (missing/bad/wrong-key
    // all refuse here, before the zip is even downloaded). In
    // placeholder mode signing is not configured, the signature asset
    // is not downloaded, and the checksum-only behaviour is unchanged
    // apart from the warning. Manual zip installs never reach this
    // code. See src/signing.rs.
    let sig_bytes = if signing::signing_configured(pinned_public_keys) {
        match sums_signature_asset(&report.release) {
            Some(asset) => Some(source.download(asset)?),
            None => None,
        }
    } else {
        None
    };
    match signing::verify_sums_signature(pinned_public_keys, &sums, sig_bytes.as_deref()) {
        Ok(SignatureOutcome::Verified) => {}
        Ok(SignatureOutcome::NotConfigured) => {
            eprintln!(
                "warning: not-configured: no release-signing public keys are pinned \
                 in this build; continuing with checksum-only verification \
                 (SHA256SUMS.txt authenticity is not established)"
            );
        }
        Err(e) => return Err(e.to_string()),
    }
    let zip = source.download(zip_asset)?;
    let sums_text = String::from_utf8_lossy(&sums);
    let expected = expected_sha256(&sums_text, &zip_asset.name)?;
    verify_sha256(&zip, &expected)?;
    let (exe, entry_name) = extract_preferred(&zip, &[CANONICAL_EXE_NAME, LEGACY_EXE_NAME])?;
    if !exe.starts_with(b"MZ") {
        return Err(format!(
            "the extracted {entry_name} is not a Windows PE (no MZ header)"
        ));
    }
    let target_exe = resolve_target_exe(install_exe, entry_name);

    // Stage with `create_new` under a pid+nanos name (never follow a
    // pre-planted file/symlink at a predictable path) and sync before
    // the swap, so a crash right after the rename cannot leave a
    // zero-filled exe at the install path (P2-09 hardening).
    let mut staged = staging_path(&target_exe);
    let mut attempts = 0u32;
    let write_result = loop {
        attempts += 1;
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&staged)
        {
            Ok(mut f) => {
                let r = f.write_all(&exe).and_then(|_| f.sync_all());
                break r
                    .map_err(|e| format!("cannot stage the new exe at {}: {e}", staged.display()));
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists && attempts < 3 => {
                staged = staging_path(&target_exe);
            }
            Err(e) => {
                break Err(format!(
                    "cannot stage the new exe at {}: {e}",
                    staged.display()
                ))
            }
        }
    };
    if let Err(e) = write_result {
        let _ = std::fs::remove_file(&staged);
        return Err(e);
    }
    let plan = SwapPlan::with_target(install_exe, &target_exe, staged, Some(sha256_hex(&exe)));
    match plan.apply() {
        Ok(()) => Ok(UpdateResult::Updated {
            from: report.current,
            to: report.latest,
            plan,
        }),
        Err(e) => {
            let _ = std::fs::remove_file(&plan.staged_exe);
            Err(e)
        }
    }
}

/// Side-by-side staging path in the install directory (same volume as
/// the exe, so the final rename is atomic). The pid+nanos suffix keeps
/// it from being a guessable fixed name; the caller opens it with
/// `create_new`.
fn staging_path(install_exe: &Path) -> PathBuf {
    let name = install_exe
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "zero-sail.exe".to_string());
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    install_exe.with_file_name(format!("{name}.new-{}-{nanos}", std::process::id()))
}

/// Resolve where the extracted entry must land (spec §2.2): only the
/// known pair (`zero-sail.exe` / `zerosail.exe`, ASCII
/// case-insensitive on the file name) may rename, and only to the
/// other member of the pair. Every other case — same name, custom
/// running name, unknown entry, or no file name — returns
/// `install_exe` verbatim, preserving today's path-preserving
/// behaviour and its on-disk casing.
fn resolve_target_exe(install_exe: &Path, entry_name: &str) -> PathBuf {
    let Some(file_name) = install_exe.file_name() else {
        return install_exe.to_path_buf();
    };
    let running = file_name.to_string_lossy();
    let known = |name: &str| {
        name.eq_ignore_ascii_case(LEGACY_EXE_NAME) || name.eq_ignore_ascii_case(CANONICAL_EXE_NAME)
    };
    if !known(&running) || !known(entry_name) || running.eq_ignore_ascii_case(entry_name) {
        return install_exe.to_path_buf();
    }
    let sibling = if entry_name.eq_ignore_ascii_case(CANONICAL_EXE_NAME) {
        CANONICAL_EXE_NAME
    } else {
        LEGACY_EXE_NAME
    };
    install_exe.with_file_name(sibling)
}

/// The running exe's path (the install target in real runs).
pub fn current_exe() -> Result<PathBuf, String> {
    std::env::current_exe().map_err(|e| format!("cannot locate the running zero-sail.exe: {e}"))
}

// ---------------------------------------------------------------------
// Checksums
// ---------------------------------------------------------------------

/// Parse a `SHA256SUMS.txt` body (`<64 hex>  <name>` or
/// `<64 hex> *<name>`); malformed lines are skipped.
pub fn parse_sha256sums(text: &str) -> Vec<(String, String)> {
    text.lines()
        .filter_map(|line| {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                return None;
            }
            let (hash, rest) = line.split_once(char::is_whitespace)?;
            if hash.len() != 64 || !hash.chars().all(|c| c.is_ascii_hexdigit()) {
                return None;
            }
            let name = rest.trim_start().trim_start_matches('*').trim();
            if name.is_empty() {
                return None;
            }
            Some((hash.to_ascii_lowercase(), name.to_string()))
        })
        .collect()
}

/// Expected digest for `file_name` in a sums file (exact name or
/// basename match). Missing entries are an error: never update without a
/// checksum to verify.
pub fn expected_sha256(sums: &str, file_name: &str) -> Result<String, String> {
    let entries = parse_sha256sums(sums);
    entries
        .iter()
        .find(|(_, name)| name == file_name || name.rsplit('/').next() == Some(file_name))
        .map(|(hash, _)| hash.clone())
        .ok_or_else(|| format!("SHA256SUMS.txt has no entry for {file_name}"))
}

/// Compare `data`'s SHA-256 with `expected` (case-insensitive hex).
pub fn verify_sha256(data: &[u8], expected: &str) -> Result<(), String> {
    let want = expected.trim().to_ascii_lowercase();
    if want.len() != 64 || !want.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err(format!("not a sha256 hex digest: {expected:?}"));
    }
    let got = sha256_hex(data);
    if got != want {
        return Err(format!(
            "sha256 mismatch:\n  got      {got}\n  expected {want}"
        ));
    }
    Ok(())
}

// ---------------------------------------------------------------------
// Minimal zip reader
// ---------------------------------------------------------------------

fn u16_at(data: &[u8], at: usize) -> Result<u16, String> {
    data.get(at..at + 2)
        .map(|b| u16::from_le_bytes([b[0], b[1]]))
        .ok_or_else(|| "zip: truncated header".to_string())
}

fn u32_at(data: &[u8], at: usize) -> Result<u32, String> {
    data.get(at..at + 4)
        .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
        .ok_or_else(|| "zip: truncated header".to_string())
}

const SIG_EOCD: &[u8] = &[0x50, 0x4b, 0x05, 0x06];
const SIG_CENTRAL: &[u8] = &[0x50, 0x4b, 0x01, 0x02];
const SIG_LOCAL: &[u8] = &[0x50, 0x4b, 0x03, 0x04];

/// Internal extraction outcome: `NotFound` is distinguished from every
/// other failure so `extract_preferred` can fall through to the next
/// preference on absence only — never on a present-but-invalid entry,
/// and never by string-matching the error text.
enum ExtractOutcome {
    NotFound,
    Other(String),
}

impl From<String> for ExtractOutcome {
    fn from(msg: String) -> Self {
        ExtractOutcome::Other(msg)
    }
}

/// Extract one file from a zip archive by basename (`zero-sail.exe`).
/// Stored and deflated entries are supported; zip64 is rejected with a
/// clear error (a ~1 MB launcher exe never needs it). The target
/// entry's claimed uncompressed size must be plausible and within
/// `MAX_ZIP_ENTRY_BYTES`; deflate output is capped while decoding.
// Retained for the updater/test surface; not used by the current binary path.
#[allow(dead_code)]
pub fn extract_zip_entry(zip: &[u8], wanted: &str) -> Result<Vec<u8>, String> {
    extract_zip_entry_capped(zip, wanted, MAX_ZIP_ENTRY_BYTES)
}

// Retained for the updater/test surface; not used by the current binary path.
#[allow(dead_code)]
fn extract_zip_entry_capped(zip: &[u8], wanted: &str, entry_cap: usize) -> Result<Vec<u8>, String> {
    match extract_zip_entry_capped_outcome(zip, wanted, entry_cap) {
        Ok(bytes) => Ok(bytes),
        Err(ExtractOutcome::NotFound) => Err(format!("zip: {wanted} not found in the archive")),
        Err(ExtractOutcome::Other(msg)) => Err(msg),
    }
}

fn extract_zip_entry_capped_outcome(
    zip: &[u8],
    wanted: &str,
    entry_cap: usize,
) -> Result<Vec<u8>, ExtractOutcome> {
    let fail = |msg: String| ExtractOutcome::Other(msg);
    // End of central directory: signature PK\x05\x06, scanned from the
    // end (it may be followed by up to 64 KiB of comment).
    if zip.len() < 22 {
        return Err(fail("zip: archive too short".to_string()));
    }
    let first = zip.len().saturating_sub(22 + 0xFFFF);
    let eocd = (first..=zip.len() - 22)
        .rev()
        .find(|&i| zip.get(i..i + 4) == Some(SIG_EOCD))
        .ok_or_else(|| "zip: end-of-central-directory record not found".to_string())?;
    let count = u16_at(zip, eocd + 10)? as usize;
    let cd_offset = u32_at(zip, eocd + 16)? as usize;

    let mut at = cd_offset;
    for _ in 0..count {
        if zip.get(at..at + 4) != Some(SIG_CENTRAL) {
            return Err(fail("zip: bad central-directory entry".to_string()));
        }
        let method = u16_at(zip, at + 10)?;
        let comp_size = u32_at(zip, at + 20)? as usize;
        let uncomp_size = u32_at(zip, at + 24)? as usize;
        let name_len = u16_at(zip, at + 28)? as usize;
        let extra_len = u16_at(zip, at + 30)? as usize;
        let comment_len = u16_at(zip, at + 32)? as usize;
        let local_offset = u32_at(zip, at + 42)? as usize;
        let name = zip
            .get(at + 46..at + 46 + name_len)
            .ok_or_else(|| "zip: truncated entry name".to_string())?;
        let name = String::from_utf8_lossy(name);
        let base = name.rsplit(['/', '\\']).next().unwrap_or(&name);
        if base == wanted {
            // Reject implausible claimed sizes outright (P2-02): 0 and
            // the zip64 sentinel used to skip the length check below,
            // and any claim above the cap must fail before it can
            // drive an allocation (`Vec::with_capacity` trusts it).
            if uncomp_size == 0 || uncomp_size == u32::MAX as usize {
                return Err(fail(format!(
                    "zip: {wanted} has an implausible uncompressed size {uncomp_size}"
                )));
            }
            if uncomp_size > entry_cap {
                return Err(fail(format!(
                    "zip: {wanted} uncompressed size {uncomp_size} \
                     exceeds the {entry_cap}-byte limit"
                )));
            }
            if comp_size == u32::MAX as usize || local_offset == u32::MAX as usize {
                return Err(fail("zip: zip64 entries are not supported".to_string()));
            }
            if zip.get(local_offset..local_offset + 4) != Some(SIG_LOCAL) {
                return Err(fail("zip: bad local file header".to_string()));
            }
            let local_name_len = u16_at(zip, local_offset + 26)? as usize;
            let local_extra_len = u16_at(zip, local_offset + 28)? as usize;
            let data_at = local_offset + 30 + local_name_len + local_extra_len;
            let compressed = zip
                .get(data_at..data_at + comp_size)
                .ok_or_else(|| "zip: truncated entry data".to_string())?;
            let out = match method {
                0 => compressed.to_vec(),
                8 => {
                    let mut out = Vec::with_capacity(uncomp_size);
                    // Cap decoded output at claimed+1 while streaming:
                    // a stream inflating past its header claim is
                    // caught by the exact-length check below without
                    // ever buffering the full expansion (P2-02).
                    flate2::read::DeflateDecoder::new(compressed)
                        .take((uncomp_size as u64).saturating_add(1))
                        .read_to_end(&mut out)
                        .map_err(|e| fail(format!("zip: deflate failed: {e}")))?;
                    out
                }
                other => return Err(fail(format!("zip: unsupported compression method {other}"))),
            };
            if out.len() != uncomp_size {
                return Err(fail(format!(
                    "zip: {} is {} bytes, expected {uncomp_size}",
                    wanted,
                    out.len()
                )));
            }
            return Ok(out);
        }
        at += 46 + name_len + extra_len + comment_len;
    }
    Err(ExtractOutcome::NotFound)
}

/// Extract the first preferred entry that exists in `zip`, returning
/// its bytes and the preference name that matched (spec §2.3). An
/// absent entry falls through to the next preference; a
/// present-but-invalid entry (over cap, truncated, bad deflate) is a
/// hard error with no fallback.
fn extract_preferred<'a>(zip: &[u8], prefs: &[&'a str]) -> Result<(Vec<u8>, &'a str), String> {
    if prefs.is_empty() {
        return Err("zip: no preferred entry names configured".to_string());
    }
    for &wanted in prefs {
        match extract_zip_entry_capped_outcome(zip, wanted, MAX_ZIP_ENTRY_BYTES) {
            Ok(bytes) => return Ok((bytes, wanted)),
            Err(ExtractOutcome::NotFound) => continue,
            Err(ExtractOutcome::Other(msg)) => return Err(msg),
        }
    }
    Err(format!(
        "zip: {} not found in the archive",
        prefs.join(" or ")
    ))
}

// ---------------------------------------------------------------------
// Exe swap
// ---------------------------------------------------------------------

/// The swap steps: `source_exe` -> `backup_exe`, an optional
/// displaced pre-existing `target_exe` -> `displaced_backup_exe`, then
/// `staged_exe` -> `target_exe`. For same-name plans `target_exe` is
/// `source_exe` and the sequence is exactly the historic one.
/// Separate from the update flow so tests can exercise it on fake
/// files in a temp directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SwapPlan {
    pub source_exe: PathBuf,
    pub target_exe: PathBuf,
    pub staged_exe: PathBuf,
    pub backup_exe: PathBuf,
    pub displaced_backup_exe: PathBuf,
    pub staged_sha256: Option<String>,
}

/// `<path>.old` backup path for `path` (OsString append, as before).
fn backup_for(path: &Path) -> PathBuf {
    let mut backup = path.as_os_str().to_os_string();
    backup.push(".old");
    PathBuf::from(backup)
}

/// Outcome of the two independent restores in [`SwapPlan::rollback`]:
/// each is `Err` only when that restore rename actually failed, with
/// the io error's message kept for honest reporting.
struct RollbackOutcome {
    source: Result<(), String>,
    displaced: Result<(), String>,
}

// `new`/`recover_backup` are retained for the updater/test surface (tests use
// `recover_backup`); not all associated items are used by the binary path.
#[allow(dead_code)]
impl SwapPlan {
    pub fn new(source_exe: impl Into<PathBuf>, staged_exe: impl Into<PathBuf>) -> Self {
        let source_exe = source_exe.into();
        Self::with_target(source_exe.clone(), source_exe, staged_exe, None)
    }

    pub fn with_target(
        source_exe: impl Into<PathBuf>,
        target_exe: impl Into<PathBuf>,
        staged_exe: impl Into<PathBuf>,
        staged_sha256: Option<String>,
    ) -> Self {
        let source_exe = source_exe.into();
        let target_exe = target_exe.into();
        let backup_exe = backup_for(&source_exe);
        let displaced_backup_exe = backup_for(&target_exe);
        Self {
            source_exe,
            target_exe,
            staged_exe: staged_exe.into(),
            backup_exe,
            displaced_backup_exe,
            staged_sha256,
        }
    }

    fn is_cross_name(&self) -> bool {
        self.target_exe != self.source_exe
    }

    /// One-line description of what will happen (printed by the CLI).
    pub fn describe(&self) -> String {
        if self.is_cross_name() {
            format!(
                "{} -> {} (backup {}, displaced backup {})",
                self.staged_exe.display(),
                self.target_exe.display(),
                self.backup_exe.display(),
                self.displaced_backup_exe.display()
            )
        } else {
            format!(
                "{} -> {} (backup {})",
                self.staged_exe.display(),
                self.target_exe.display(),
                self.backup_exe.display()
            )
        }
    }

    /// Roll back a partially applied swap: restore the source from
    /// `backup_exe` first, then (when the target was displaced) the
    /// target from `displaced_backup_exe`. Both restores are always
    /// attempted so the caller can report each outcome honestly.
    fn rollback(
        &self,
        rename: &dyn Fn(&Path, &Path) -> std::io::Result<()>,
        displaced: bool,
    ) -> RollbackOutcome {
        let source = rename(&self.backup_exe, &self.source_exe).map_err(|e| e.to_string());
        let displaced_result = if displaced {
            rename(&self.displaced_backup_exe, &self.target_exe).map_err(|e| e.to_string())
        } else {
            Ok(())
        };
        RollbackOutcome {
            source,
            displaced: displaced_result,
        }
    }

    /// The `; ...` segment of an error message reporting what the
    /// rollback in [`SwapPlan::rollback`] actually achieved, naming
    /// each failed restore for manual renaming, source first.
    fn rollback_message(&self, outcome: &RollbackOutcome, displaced: bool) -> String {
        let mut msg = String::new();
        match &outcome.source {
            Ok(()) => {
                msg.push_str(&format!(
                    "; the original exe was restored from {}",
                    self.backup_exe.display()
                ));
            }
            Err(restore_err) => {
                msg.push_str(&format!(
                    "; restoring the original from {} also failed ({restore_err}); \
                     rename {} to {} manually",
                    self.backup_exe.display(),
                    self.backup_exe.display(),
                    self.source_exe.display()
                ));
            }
        }
        if displaced {
            match &outcome.displaced {
                Ok(()) => {
                    if outcome.source.is_ok() {
                        msg.push_str(&format!(
                            " and the displaced target was restored from {}",
                            self.displaced_backup_exe.display()
                        ));
                    } else {
                        msg.push_str(&format!(
                            "; the displaced target was restored from {}",
                            self.displaced_backup_exe.display()
                        ));
                    }
                }
                Err(restore_err) => {
                    msg.push_str(&format!(
                        "; restoring the displaced target from {} also failed ({restore_err}); \
                         rename {} to {} manually",
                        self.displaced_backup_exe.display(),
                        self.displaced_backup_exe.display(),
                        self.target_exe.display()
                    ));
                }
            }
        }
        msg
    }

    /// Recover leftover backups from an interrupted earlier swap
    /// (P2-09), generalised for cross-name plans without resurrecting
    /// the old name (spec §2.5, W-1): after a successful forward
    /// migration the source is legitimately absent and its `.old`
    /// backup legitimately present, so the cross-name primary arm
    /// only fires when the target is also absent (the swap
    /// demonstrably never completed). The secondary arm restores a
    /// displaced target whose promotion never happened. For
    /// same-name plans both arms reduce to the historic single
    /// check. When the running exe itself is gone, no surviving code
    /// can run this — the user renames `.old` manually (see the
    /// usage text and the missing-source error in `apply`).
    pub fn recover_backup(&self) -> Result<(), String> {
        self.recover_backup_inner(&|from: &Path, to: &Path| std::fs::rename(from, to))
    }

    fn recover_backup_inner(
        &self,
        rename: &dyn Fn(&Path, &Path) -> std::io::Result<()>,
    ) -> Result<(), String> {
        if self.is_cross_name() {
            // Primary: only when the swap demonstrably never
            // completed (target present => post-success state, W-1
            // split-brain guard: never resurrect the old name).
            if !self.source_exe.is_file() && self.backup_exe.is_file() && !self.target_exe.is_file()
            {
                rename(&self.backup_exe, &self.source_exe).map_err(|e| {
                    format!(
                        "the installed exe {} is missing but its backup {} exists \
                         and could not be restored ({e}); rename {} to {} manually",
                        self.source_exe.display(),
                        self.backup_exe.display(),
                        self.backup_exe.display(),
                        self.source_exe.display()
                    )
                })?;
            }
            // Secondary: a displaced target whose promotion never
            // happened. Runs after the primary arm, so a both-missing
            // crash window restores source, then target.
            if self.source_exe.is_file()
                && !self.target_exe.is_file()
                && self.displaced_backup_exe.is_file()
            {
                rename(&self.displaced_backup_exe, &self.target_exe).map_err(|e| {
                    format!(
                        "the target exe {} is missing but its displaced backup {} exists \
                         and could not be restored ({e}); rename {} to {} manually",
                        self.target_exe.display(),
                        self.displaced_backup_exe.display(),
                        self.displaced_backup_exe.display(),
                        self.target_exe.display()
                    )
                })?;
            }
        } else if !self.source_exe.is_file() && self.backup_exe.is_file() {
            rename(&self.backup_exe, &self.source_exe).map_err(|e| {
                format!(
                    "the installed exe {} is missing but its backup {} exists \
                     and could not be restored ({e}); rename {} to {} manually",
                    self.source_exe.display(),
                    self.backup_exe.display(),
                    self.backup_exe.display(),
                    self.source_exe.display()
                )
            })?;
        }
        Ok(())
    }

    /// Perform the swap. On failure the original exe is restored when
    /// possible; a stale `.old` from a previous update is replaced.
    /// Plans are single-use when cross-name (see spec §2.6): a second
    /// `apply` of a consumed cross-name plan fails at the missing
    /// source check without resurrecting the old name.
    pub fn apply(&self) -> Result<(), String> {
        self.apply_inner(&|from: &Path, to: &Path| std::fs::rename(from, to))
    }

    fn apply_inner(
        &self,
        rename: &dyn Fn(&Path, &Path) -> std::io::Result<()>,
    ) -> Result<(), String> {
        let cross_name = self.is_cross_name();
        self.recover_backup_inner(rename)?;
        if !self.staged_exe.is_file() {
            return Err(format!(
                "staged exe {} is missing",
                self.staged_exe.display()
            ));
        }
        if !self.source_exe.is_file() {
            // Name the manual restore(s) in priority order: the
            // source backup first, then a displaced target backup
            // when one is actually present (spec §3 row 7).
            let mut msg = format!(
                "installed exe {} is missing \
                 (if {} exists, rename it to {} manually",
                self.source_exe.display(),
                self.backup_exe.display(),
                self.source_exe.display()
            );
            if cross_name && self.displaced_backup_exe.is_file() {
                msg.push_str(&format!(
                    "; rename {} to {} manually",
                    self.displaced_backup_exe.display(),
                    self.target_exe.display()
                ));
            }
            msg.push(')');
            return Err(msg);
        }
        if self.target_exe.parent() != self.source_exe.parent() {
            return Err(format!(
                "target exe {} is in a different directory than the source exe {}; \
                 refusing to swap across directories",
                self.target_exe.display(),
                self.source_exe.display()
            ));
        }
        // Pre-promotion digest check (spec §2.4 step 0), only when
        // the plan carries the extracted bytes' digest: a mismatch
        // here means the staged file changed since verification, and
        // nothing has moved yet.
        if let Some(expected) = &self.staged_sha256 {
            let staged_bytes = std::fs::read(&self.staged_exe).map_err(|e| {
                format!(
                    "cannot read staged exe {} for its pre-swap sha256 check: {e}",
                    self.staged_exe.display()
                )
            })?;
            verify_sha256(&staged_bytes, expected).map_err(|e| {
                format!(
                    "staged exe {} failed its pre-swap sha256 check: {e}; nothing was moved",
                    self.staged_exe.display()
                )
            })?;
        }
        // Remove stale backups BEFORE any move (spec §2.4 step 1):
        // either slot failing aborts with source, target and staged
        // untouched.
        if self.backup_exe.exists() {
            std::fs::remove_file(&self.backup_exe).map_err(|e| {
                format!(
                    "cannot remove the stale backup {}: {e}",
                    self.backup_exe.display()
                )
            })?;
        }
        let target_preexists = cross_name && self.target_exe.exists();
        if target_preexists && self.displaced_backup_exe.exists() {
            std::fs::remove_file(&self.displaced_backup_exe).map_err(|e| {
                format!(
                    "cannot remove the stale backup {}: {e}",
                    self.displaced_backup_exe.display()
                )
            })?;
        }
        // A running Windows exe can be renamed (but not overwritten),
        // which is why the swap goes through a backup name.
        rename(&self.source_exe, &self.backup_exe).map_err(|e| {
            format!(
                "cannot move {} to {}: {e}",
                self.source_exe.display(),
                self.backup_exe.display()
            )
        })?;
        // Cross-name only: displace a pre-existing target to its own
        // `.old` slot (rename onto an existing file fails on
        // Windows). On failure roll the source move back.
        let mut displaced = false;
        if target_preexists {
            match rename(&self.target_exe, &self.displaced_backup_exe) {
                Ok(()) => displaced = true,
                Err(e) => {
                    let outcome = self.rollback(rename, false);
                    return Err(format!(
                        "cannot move {} to {}: {e}{}",
                        self.target_exe.display(),
                        self.displaced_backup_exe.display(),
                        self.rollback_message(&outcome, false)
                    ));
                }
            }
        }
        // No copy-to-final fallback: a copy could leave a partial
        // exe at the target path. Restore the backups instead, and
        // only claim an original was restored when that rename
        // actually succeeded (P2-09).
        if let Err(rename_err) = rename(&self.staged_exe, &self.target_exe) {
            let outcome = self.rollback(rename, displaced);
            return Err(format!(
                "cannot place the new exe at {}: {rename_err}{}",
                self.target_exe.display(),
                self.rollback_message(&outcome, displaced)
            ));
        }
        // Post-promotion digest check (spec §2.4 step 5): corrupted
        // bytes at the target are quarantined to the staged path
        // (whose cleanup is the caller's job) and both originals are
        // rolled back.
        if let Some(expected) = &self.staged_sha256 {
            let placed_check = std::fs::read(&self.target_exe)
                .map_err(|e| format!("cannot read the placed exe: {e}"))
                .and_then(|bytes| verify_sha256(&bytes, expected));
            if let Err(detail) = placed_check {
                let quarantine = rename(&self.target_exe, &self.staged_exe);
                let outcome = self.rollback(rename, displaced);
                let mut msg = format!(
                    "the placed exe {} failed its post-swap sha256 check: {detail}",
                    self.target_exe.display()
                );
                match quarantine {
                    Ok(()) => {
                        msg.push_str(&format!(
                            "; the bad file was quarantined at {}",
                            self.staged_exe.display()
                        ));
                    }
                    Err(e) => {
                        msg.push_str(&format!(
                            "; the bad file could not be quarantined at {} ({e}); \
                             remove {} manually",
                            self.staged_exe.display(),
                            self.target_exe.display()
                        ));
                    }
                }
                msg.push_str(&self.rollback_message(&outcome, displaced));
                return Err(msg);
            }
        }
        Ok(())
    }
}

// ---------------------------------------------------------------------
// CLI entry point
// ---------------------------------------------------------------------

const UPDATE_USAGE: &str = "\
zero-sail update - self-update from the project's GitHub releases

USAGE:
  zero-sail update [--check] [--skip-prerelease]

Downloads the newest release's zerosail-<ver>-windows-x86_64.zip (or
the legacy zero-sail-<ver>-windows-x86_64.zip), verifies its SHA-256
against SHA256SUMS.txt, extracts zerosail.exe (or legacy zero-sail.exe)
and swaps it in beside the running exe (the old one is kept as
<name>.old). Relaunch zero-sail afterwards - the update command never
starts the new exe itself. If an interrupted swap ever leaves the exe
missing, rename <name>.old back manually.

  --check            Print the current and latest versions plus asset
                     names, then exit. Exit code 0 = up to date,
                     1 = an update is available (documented, not an
                     error).
  --skip-prerelease  Ignore GitHub pre-releases (they are included by
                     default while the project has no stable release).

Self-update (the swap) is Windows-only; --check works everywhere.
On Linux/macOS, download the platform tarball
(zerosail-<ver>-linux-x86_64.tar.gz / -macos-aarch64.tar.gz, or the
legacy zero-sail-* names) manually instead - it is experimental and
runtime is untested there.
";

/// What the parsed `update` arguments asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UpdateAction {
    /// No flags: perform a real self-update (the destructive path).
    Apply,
    /// `--check`: report versions/assets without downloading or swapping.
    Check,
    /// `--help`/`-h`: print usage and exit without any action.
    Help,
}

/// Strictly parsed `zero-sail update` arguments.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateArgs {
    pub action: UpdateAction,
    pub include_prereleases: bool,
}

/// Parse `update` arguments without doing any network or filesystem work.
///
/// `args[0]` is the `update` subcommand word (as passed by `main`); the
/// flags follow in `args[1..]`. Every token must be a known flag — an
/// unknown flag or a stray positional is an error, so a typo of
/// `--check` (for example `--chek`) can never fall through to the
/// destructive apply path. `--help`/`-h` wins over other flags;
/// `--check` selects the dry run; with no flags the action is `Apply`.
pub fn parse_update_args(args: &[String]) -> Result<UpdateArgs, String> {
    let mut help = false;
    let mut check = false;
    let mut skip_prerelease = false;
    for arg in args.iter().skip(1) {
        match arg.as_str() {
            "--help" | "-h" => help = true,
            "--check" => check = true,
            "--skip-prerelease" => skip_prerelease = true,
            other => {
                return Err(format!(
                    "unrecognized argument '{other}'; expected --check, \
                     --skip-prerelease, --help or -h\n\n{UPDATE_USAGE}"
                ));
            }
        }
    }
    let action = if help {
        UpdateAction::Help
    } else if check {
        UpdateAction::Check
    } else {
        UpdateAction::Apply
    };
    Ok(UpdateArgs {
        action,
        include_prereleases: !skip_prerelease,
    })
}

/// `zero-sail update` subcommand.
pub fn run_update(args: &[String]) -> ExitCode {
    let parsed = match parse_update_args(args) {
        Ok(parsed) => parsed,
        Err(e) => {
            eprintln!("update: {e}");
            return ExitCode::FAILURE;
        }
    };
    if parsed.action == UpdateAction::Help {
        print!("{UPDATE_USAGE}");
        return ExitCode::SUCCESS;
    }
    let check = parsed.action == UpdateAction::Check;
    let include_prereleases = parsed.include_prereleases;
    if !check && !cfg!(windows) {
        eprintln!(
            "update: self-update is only supported on Windows (this host is {}); \
             download the newest release asset for this platform manually \
             from the release page, or use `zero-sail update --check` \
             to check for a release",
            std::env::consts::OS
        );
        return ExitCode::FAILURE;
    }
    let source = match GitHubReleases::new(DEFAULT_REPO) {
        Ok(source) => source,
        Err(e) => {
            eprintln!("update: {e}");
            return ExitCode::FAILURE;
        }
    };
    let current = current_version();
    if check {
        return match check_for_update(&source, &current, include_prereleases) {
            Ok(report) => {
                println!("current: v{}", report.current);
                println!(
                    "latest:  v{} (tag {})",
                    report.latest, report.release.tag_name
                );
                let asset = platform_asset(&report.release, std::env::consts::OS)
                    .map(|a| a.name.clone())
                    .unwrap_or_else(|| match std::env::consts::OS {
                        "linux" => {
                            "(missing zerosail-* or zero-sail-*-linux-x86_64.tar.gz)".to_string()
                        }
                        "macos" => {
                            "(missing zerosail-* or zero-sail-*-macos-aarch64.tar.gz)".to_string()
                        }
                        _ => "(missing zerosail-* or zero-sail-*-windows-x86_64.zip)".to_string(),
                    });
                let sums = sums_asset(&report.release)
                    .map(|a| a.name.clone())
                    .unwrap_or_else(|| "(missing SHA256SUMS.txt)".to_string());
                println!("assets:  {asset}, {sums}");
                if report.update_available {
                    if cfg!(windows) {
                        println!("update available - run `zero-sail update`");
                    } else {
                        println!(
                            "update available - download the platform asset manually \
                             from the release page (self-update is Windows-only)"
                        );
                    }
                    // Documented: 1 means "update available" in --check mode.
                    ExitCode::from(1)
                } else {
                    println!("up to date");
                    ExitCode::SUCCESS
                }
            }
            Err(e) => {
                eprintln!("update check failed: {e}");
                ExitCode::FAILURE
            }
        };
    }
    let install_exe = match current_exe() {
        Ok(p) => p,
        Err(e) => {
            eprintln!("update: {e}");
            return ExitCode::FAILURE;
        }
    };
    println!("current: v{current}; checking {DEFAULT_REPO} ...");
    match perform_update(&source, &current, include_prereleases, &install_exe) {
        Ok(UpdateResult::UpToDate { current, latest }) => {
            println!("already up to date (current v{current}, latest release v{latest})");
            ExitCode::SUCCESS
        }
        Ok(UpdateResult::Updated { from, to, plan }) => {
            println!("updated v{from} -> v{to}");
            println!("  {}", plan.describe());
            if plan.target_exe != plan.source_exe {
                println!(
                    "relaunch {} to use the new version \
                     (the previous exe is kept at {}; shortcuts pointing at {} \
                     will need updating)",
                    plan.target_exe.display(),
                    plan.backup_exe.display(),
                    plan.source_exe.display()
                );
            } else {
                println!(
                    "relaunch zero-sail to use the new version \
                     (the previous exe is kept at {})",
                    plan.backup_exe.display()
                );
            }
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("update failed: {e}");
            ExitCode::FAILURE
        }
    }
}

// ---------------------------------------------------------------------
// Tests (no network: static source, in-memory zip/sums fixtures)
// ---------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn v(s: &str) -> Version {
        Version::parse(s).unwrap_or_else(|| panic!("{s} parses"))
    }

    /// Build the argument vector `main` passes for `zero-sail update ...`.
    fn update_args(flags: &[&str]) -> Vec<String> {
        let mut args = vec!["update".to_string()];
        args.extend(flags.iter().map(|f| f.to_string()));
        args
    }

    #[test]
    fn parse_update_args_no_flags_means_apply() {
        assert_eq!(
            parse_update_args(&update_args(&[])).unwrap(),
            UpdateArgs {
                action: UpdateAction::Apply,
                include_prereleases: true,
            }
        );
    }

    #[test]
    fn parse_update_args_help_and_short_help() {
        for flag in ["--help", "-h"] {
            assert_eq!(
                parse_update_args(&update_args(&[flag])).unwrap(),
                UpdateArgs {
                    action: UpdateAction::Help,
                    include_prereleases: true,
                }
            );
        }
        // Help is non-destructive and wins if combined with other flags.
        assert_eq!(
            parse_update_args(&update_args(&["--check", "-h"]))
                .unwrap()
                .action,
            UpdateAction::Help
        );
    }

    #[test]
    fn parse_update_args_check_and_skip_prerelease() {
        assert_eq!(
            parse_update_args(&update_args(&["--check"])).unwrap(),
            UpdateArgs {
                action: UpdateAction::Check,
                include_prereleases: true,
            }
        );
        assert_eq!(
            parse_update_args(&update_args(&["--skip-prerelease"])).unwrap(),
            UpdateArgs {
                action: UpdateAction::Apply,
                include_prereleases: false,
            }
        );
        // Both flags together: dry run that ignores pre-releases.
        assert_eq!(
            parse_update_args(&update_args(&["--check", "--skip-prerelease"])).unwrap(),
            UpdateArgs {
                action: UpdateAction::Check,
                include_prereleases: false,
            }
        );
    }

    #[test]
    fn parse_update_args_rejects_unknown_flag_assignment_and_positional() {
        for bad in ["--chek", "--check=true", "extra.bin", "-x"] {
            let err = parse_update_args(&update_args(&[bad])).unwrap_err();
            assert!(err.contains("unrecognized argument"), "{err}");
            assert!(err.contains(bad), "{err}");
            assert!(err.contains("USAGE:"), "{err}");
        }
        // A typo mixed with a valid flag is still rejected — it must not
        // silently select the apply path.
        assert!(parse_update_args(&update_args(&["--check", "--chek"])).is_err());
    }

    #[test]
    fn validate_asset_url_allows_github_and_cdn_hosts() {
        validate_asset_url(
            "https://github.com/Benthic-Systems/ZEROSAIL/releases/download/v0.1.0/z.zip",
        )
        .unwrap();
        validate_asset_url(
            "https://objects.githubusercontent.com/github-production-release-asset.zip",
        )
        .unwrap();
        validate_asset_url("https://github-releases.githubusercontent.com/asset.zip").unwrap();
        // A port and uppercase host are still GitHub.
        validate_asset_url("https://GITHUB.COM:443/a/b").unwrap();
    }

    #[test]
    fn validate_asset_url_rejects_http_and_non_github_hosts() {
        let bad = [
            "http://github.com/a/b.zip",
            "https://example.invalid/a.zip",
            "https://github.com.evil.example/a.zip",
            "https://evil.example/github.com/a.zip",
            "https://user@github.com/a.zip",
            "https:///missing-host",
            "ftp://github.com/a.zip",
            "github.com/a.zip",
        ];
        for url in bad {
            let err = validate_asset_url(url).unwrap_err();
            assert!(err.contains("refusing asset URL"), "{err}");
            assert!(err.contains(url), "{err}");
        }
    }

    #[test]
    fn version_parsing_accepts_v_prefix_and_partial_cores() {
        assert_eq!(
            v("0.1.0"),
            Version {
                major: 0,
                minor: 1,
                patch: 0,
                pre: vec![]
            }
        );
        assert_eq!(v("v0.1.0"), v("0.1.0"));
        assert_eq!(v("1"), v("1.0.0"));
        assert_eq!(v("1.2"), v("1.2.0"));
        assert_eq!(v("0.1.0-pre.1+build.7"), v("0.1.0-pre.1"));
        assert!(Version::parse("not-a-version").is_none());
        assert!(Version::parse("1.2.3.4").is_none());
    }

    #[test]
    fn version_ordering_handles_prereleases() {
        // A pre-release is older than its release.
        assert!(v("0.1.0-pre.1") < v("0.1.0"));
        assert!(v("0.1.0-rc.1") < v("0.1.0"));
        // Numeric identifiers compare numerically, not lexically.
        assert!(v("0.1.0-pre.2") > v("0.1.0-pre.1"));
        assert!(v("0.1.0-pre.10") > v("0.1.0-pre.2"));
        // Numeric sorts before alphanumeric (semver).
        assert!(v("0.1.0-1") < v("0.1.0-alpha"));
        // Core versions dominate the pre-release suffix.
        assert!(v("0.1.1-pre.1") > v("0.1.0"));
        assert!(v("1.0.0") > v("0.99.99"));
        assert_eq!(v("0.1.0"), v("0.1.0"));
    }

    fn release(tag: &str, prerelease: bool, assets: &[&str]) -> Release {
        Release {
            tag_name: tag.to_string(),
            draft: false,
            prerelease,
            assets: assets
                .iter()
                .map(|name| Asset {
                    name: name.to_string(),
                    browser_download_url: format!("https://example.invalid/{name}"),
                    size: 0,
                })
                .collect(),
        }
    }

    #[test]
    fn latest_release_includes_prereleases_by_default() {
        let releases = vec![
            release("v0.1.0", false, &[]),
            release("v0.1.1-pre.2", true, &[]),
            release("v0.1.1-pre.1", true, &[]),
            release("v0.2.0", true, &[]),
        ];
        assert_eq!(latest_release(&releases, true).unwrap().tag_name, "v0.2.0");
        assert_eq!(latest_release(&releases, false).unwrap().tag_name, "v0.1.0");
        // Drafts are never candidates.
        let mut draft = release("v9.9.9", false, &[]);
        draft.draft = true;
        let releases = vec![release("v0.1.0", false, &[]), draft];
        assert_eq!(latest_release(&releases, true).unwrap().tag_name, "v0.1.0");
        assert!(latest_release(&[], true).is_none());
    }

    #[test]
    fn asset_selection_picks_the_windows_zip_and_sums() {
        let r = release(
            "v0.2.0",
            false,
            &[
                "zero-sail-0.2.0-linux-x86_64.tar.gz",
                "zero-sail-0.2.0-windows-x86_64.zip",
                "SHA256SUMS.txt",
            ],
        );
        assert_eq!(
            windows_zip_asset(&r).unwrap().name,
            "zero-sail-0.2.0-windows-x86_64.zip"
        );
        assert_eq!(sums_asset(&r).unwrap().name, "SHA256SUMS.txt");
        let bare = release("v0.2.0", false, &["SHA256SUMS.txt"]);
        assert!(windows_zip_asset(&bare).is_none());
        assert!(sums_asset(&release("v0.2.0", false, &[])).is_none());
    }

    #[test]
    fn platform_asset_selection_picks_per_os_without_cross_picks() {
        // Deliberately shuffled: selection is by pattern, not position.
        let r = release(
            "v0.2.0",
            false,
            &[
                "zero-sail-0.2.0-macos-aarch64.tar.gz",
                "SHA256SUMS.txt",
                "zero-sail-0.2.0-windows-x86_64.zip",
                "zero-sail-0.2.0-linux-x86_64.tar.gz",
            ],
        );
        assert_eq!(
            windows_zip_asset(&r).unwrap().name,
            "zero-sail-0.2.0-windows-x86_64.zip"
        );
        assert_eq!(
            linux_tar_asset(&r).unwrap().name,
            "zero-sail-0.2.0-linux-x86_64.tar.gz"
        );
        assert_eq!(
            macos_tar_asset(&r).unwrap().name,
            "zero-sail-0.2.0-macos-aarch64.tar.gz"
        );
        assert_eq!(
            platform_asset(&r, "windows").unwrap().name,
            "zero-sail-0.2.0-windows-x86_64.zip"
        );
        assert_eq!(
            platform_asset(&r, "linux").unwrap().name,
            "zero-sail-0.2.0-linux-x86_64.tar.gz"
        );
        assert_eq!(
            platform_asset(&r, "macos").unwrap().name,
            "zero-sail-0.2.0-macos-aarch64.tar.gz"
        );
        // Unknown hosts never fall back to another platform's asset.
        assert!(platform_asset(&r, "freebsd").is_none());
        assert!(platform_asset(&r, "").is_none());
    }

    #[test]
    fn platform_asset_selection_missing_asset_is_none() {
        let win_only = release(
            "v0.2.0",
            false,
            &["zero-sail-0.2.0-windows-x86_64.zip", "SHA256SUMS.txt"],
        );
        assert!(linux_tar_asset(&win_only).is_none());
        assert!(macos_tar_asset(&win_only).is_none());
        assert!(platform_asset(&win_only, "linux").is_none());
        assert!(platform_asset(&win_only, "macos").is_none());
        assert!(platform_asset(&win_only, "windows").is_some());
        let empty = release("v0.2.0", false, &[]);
        assert!(windows_zip_asset(&empty).is_none());
        assert!(linux_tar_asset(&empty).is_none());
        assert!(macos_tar_asset(&empty).is_none());
        assert!(platform_asset(&empty, "windows").is_none());
        assert!(platform_asset(&empty, "linux").is_none());
        assert!(platform_asset(&empty, "macos").is_none());
    }

    #[test]
    fn dual_name_asset_selection_is_deterministic_and_accepts_new_names() {
        // During the rename transition a release carries both the legacy
        // `zero-sail-*` and the canonical `zerosail-*` assets. Selection
        // must prefer the canonical name regardless of the order the API
        // lists them in, so the updater never depends on asset ordering.
        let both = release(
            "v0.2.0",
            false,
            &[
                "SHA256SUMS.txt",
                "zero-sail-0.2.0-windows-x86_64.zip",
                "zerosail-0.2.0-windows-x86_64.zip",
                "zero-sail-0.2.0-linux-x86_64.tar.gz",
                "zerosail-0.2.0-linux-x86_64.tar.gz",
                "zero-sail-0.2.0-macos-aarch64.tar.gz",
                "zerosail-0.2.0-macos-aarch64.tar.gz",
            ],
        );
        assert_eq!(
            windows_zip_asset(&both).unwrap().name,
            "zerosail-0.2.0-windows-x86_64.zip"
        );
        assert_eq!(
            linux_tar_asset(&both).unwrap().name,
            "zerosail-0.2.0-linux-x86_64.tar.gz"
        );
        assert_eq!(
            macos_tar_asset(&both).unwrap().name,
            "zerosail-0.2.0-macos-aarch64.tar.gz"
        );
        assert_eq!(
            platform_asset(&both, "windows").unwrap().name,
            "zerosail-0.2.0-windows-x86_64.zip"
        );

        // New-name-only releases work for every platform (legacy-only
        // releases stay covered by the tests above).
        let new_only = release(
            "v0.2.0",
            false,
            &[
                "zerosail-0.2.0-windows-x86_64.zip",
                "zerosail-0.2.0-linux-x86_64.tar.gz",
                "zerosail-0.2.0-macos-aarch64.tar.gz",
                "SHA256SUMS.txt",
            ],
        );
        assert_eq!(
            windows_zip_asset(&new_only).unwrap().name,
            "zerosail-0.2.0-windows-x86_64.zip"
        );
        assert_eq!(
            linux_tar_asset(&new_only).unwrap().name,
            "zerosail-0.2.0-linux-x86_64.tar.gz"
        );
        assert_eq!(
            macos_tar_asset(&new_only).unwrap().name,
            "zerosail-0.2.0-macos-aarch64.tar.gz"
        );

        // SHA256SUMS.txt lists both namespaces; either selected asset must
        // resolve its expected hash by exact asset name.
        let abc = sha256_hex(b"abc");
        let sums = format!(
            "{abc}  zero-sail-0.2.0-windows-x86_64.zip\n\
             {abc}  zerosail-0.2.0-windows-x86_64.zip\n"
        );
        assert_eq!(
            expected_sha256(&sums, "zero-sail-0.2.0-windows-x86_64.zip").unwrap(),
            abc
        );
        assert_eq!(
            expected_sha256(&sums, "zerosail-0.2.0-windows-x86_64.zip").unwrap(),
            abc
        );
    }

    #[test]
    fn sums_parsing_and_expected_digest() {
        let abc = sha256_hex(b"abc");
        let text = format!(
            "# comment\n{abc}  zero-sail-0.2.0-windows-x86_64.zip\n\
             {abc} *SHA256SUMS.txt\nnot-a-hash  ignored.bin\n\n"
        );
        let entries = parse_sha256sums(&text);
        assert_eq!(entries.len(), 2, "{entries:?}");
        assert_eq!(
            expected_sha256(&text, "zero-sail-0.2.0-windows-x86_64.zip").unwrap(),
            abc
        );
        // The star marker and directory prefixes are tolerated.
        assert_eq!(expected_sha256(&text, "SHA256SUMS.txt").unwrap(), abc);
        assert!(expected_sha256(&text, "other.zip").is_err());
    }

    #[test]
    fn checksum_verification_accepts_match_and_rejects_mismatch() {
        let abc = sha256_hex(b"abc");
        verify_sha256(b"abc", &abc).unwrap();
        verify_sha256(b"abc", &abc.to_ascii_uppercase()).unwrap();
        let err = verify_sha256(b"abc", &sha256_hex(b"abd")).unwrap_err();
        assert!(err.contains("sha256 mismatch"), "{err}");
        assert!(verify_sha256(b"abc", "short").is_err());
    }

    /// Minimal stored zip: local header + central directory + EOCD.
    fn stored_zip(name: &str, data: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        let crc = 0u32;
        // Local file header.
        out.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
        out.extend_from_slice(&20u16.to_le_bytes()); // version needed
        out.extend_from_slice(&0u16.to_le_bytes()); // flags
        out.extend_from_slice(&0u16.to_le_bytes()); // method: stored
        out.extend_from_slice(&0u32.to_le_bytes()); // time/date
        out.extend_from_slice(&crc.to_le_bytes());
        out.extend_from_slice(&(data.len() as u32).to_le_bytes());
        out.extend_from_slice(&(data.len() as u32).to_le_bytes());
        out.extend_from_slice(&(name.len() as u16).to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes()); // extra
        out.extend_from_slice(name.as_bytes());
        out.extend_from_slice(data);
        let cd_offset = out.len();
        // Central directory.
        out.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
        out.extend_from_slice(&20u16.to_le_bytes()); // made by
        out.extend_from_slice(&20u16.to_le_bytes()); // version needed
        out.extend_from_slice(&0u16.to_le_bytes()); // flags
        out.extend_from_slice(&0u16.to_le_bytes()); // method
        out.extend_from_slice(&0u32.to_le_bytes()); // time/date
        out.extend_from_slice(&crc.to_le_bytes());
        out.extend_from_slice(&(data.len() as u32).to_le_bytes());
        out.extend_from_slice(&(data.len() as u32).to_le_bytes());
        out.extend_from_slice(&(name.len() as u16).to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes()); // extra
        out.extend_from_slice(&0u16.to_le_bytes()); // comment
        out.extend_from_slice(&0u16.to_le_bytes()); // disk
        out.extend_from_slice(&0u16.to_le_bytes()); // internal attrs
        out.extend_from_slice(&0u32.to_le_bytes()); // external attrs
        out.extend_from_slice(&0u32.to_le_bytes()); // local offset
        out.extend_from_slice(name.as_bytes());
        let cd_size = out.len() - cd_offset;
        // EOCD.
        out.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes()); // disk
        out.extend_from_slice(&0u16.to_le_bytes()); // cd disk
        out.extend_from_slice(&1u16.to_le_bytes()); // entries this disk
        out.extend_from_slice(&1u16.to_le_bytes()); // entries total
        out.extend_from_slice(&(cd_size as u32).to_le_bytes());
        out.extend_from_slice(&(cd_offset as u32).to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes()); // comment
        out
    }

    /// Minimal stored zip with N entries: local headers, then the
    /// central directory recording each local offset, then EOCD.
    fn stored_zip_multi(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut central = Vec::new();
        for (name, data) in entries {
            let local_offset = out.len() as u32;
            // Local file header.
            out.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
            out.extend_from_slice(&20u16.to_le_bytes()); // version needed
            out.extend_from_slice(&0u16.to_le_bytes()); // flags
            out.extend_from_slice(&0u16.to_le_bytes()); // method: stored
            out.extend_from_slice(&0u32.to_le_bytes()); // time/date
            out.extend_from_slice(&0u32.to_le_bytes()); // crc
            out.extend_from_slice(&(data.len() as u32).to_le_bytes());
            out.extend_from_slice(&(data.len() as u32).to_le_bytes());
            out.extend_from_slice(&(name.len() as u16).to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes()); // extra
            out.extend_from_slice(name.as_bytes());
            out.extend_from_slice(data);
            // Central directory entry.
            central.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
            central.extend_from_slice(&20u16.to_le_bytes()); // made by
            central.extend_from_slice(&20u16.to_le_bytes()); // version needed
            central.extend_from_slice(&0u16.to_le_bytes()); // flags
            central.extend_from_slice(&0u16.to_le_bytes()); // method
            central.extend_from_slice(&0u32.to_le_bytes()); // time/date
            central.extend_from_slice(&0u32.to_le_bytes()); // crc
            central.extend_from_slice(&(data.len() as u32).to_le_bytes());
            central.extend_from_slice(&(data.len() as u32).to_le_bytes());
            central.extend_from_slice(&(name.len() as u16).to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes()); // extra
            central.extend_from_slice(&0u16.to_le_bytes()); // comment
            central.extend_from_slice(&0u16.to_le_bytes()); // disk
            central.extend_from_slice(&0u16.to_le_bytes()); // internal attrs
            central.extend_from_slice(&0u32.to_le_bytes()); // external attrs
            central.extend_from_slice(&local_offset.to_le_bytes());
            central.extend_from_slice(name.as_bytes());
        }
        let cd_offset = out.len();
        out.extend_from_slice(&central);
        let cd_size = central.len();
        let count = entries.len() as u16;
        // EOCD.
        out.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes()); // disk
        out.extend_from_slice(&0u16.to_le_bytes()); // cd disk
        out.extend_from_slice(&count.to_le_bytes()); // entries this disk
        out.extend_from_slice(&count.to_le_bytes()); // entries total
        out.extend_from_slice(&(cd_size as u32).to_le_bytes());
        out.extend_from_slice(&(cd_offset as u32).to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes()); // comment
        out
    }

    #[test]
    fn zip_extracts_stored_and_deflated_entries() {
        let zip = stored_zip("bin/zero-sail.exe", b"MZ-stored");
        assert_eq!(
            extract_zip_entry(&zip, "zero-sail.exe").unwrap(),
            b"MZ-stored"
        );
        assert!(extract_zip_entry(&zip, "other.exe").is_err());

        // Deflated entry: same layout, method 8, deflate the payload.
        let payload = b"MZ-deflated-payload".repeat(10);
        let mut enc =
            flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::default());
        std::io::Write::write_all(&mut enc, &payload).unwrap();
        let compressed = enc.finish().unwrap();
        let mut zip = stored_zip("zero-sail.exe", &compressed);
        // Patch method fields (local header +8, central directory +10)
        // and the compressed/uncompressed sizes.
        let cd_offset =
            u32::from_le_bytes(zip[zip.len() - 6..zip.len() - 2].try_into().unwrap()) as usize;
        for at in [8usize, cd_offset + 10] {
            zip[at..at + 2].copy_from_slice(&8u16.to_le_bytes());
        }
        for at in [18usize, cd_offset + 20] {
            zip[at..at + 4].copy_from_slice(&(compressed.len() as u32).to_le_bytes());
        }
        for at in [22usize, cd_offset + 24] {
            zip[at..at + 4].copy_from_slice(&(payload.len() as u32).to_le_bytes());
        }
        assert_eq!(extract_zip_entry(&zip, "zero-sail.exe").unwrap(), payload);
    }

    /// Deflated zip whose headers claim `claimed_uncomp` inflated bytes
    /// for `payload` (which may lie in either direction).
    fn deflated_zip(payload: &[u8], claimed_uncomp: u32) -> Vec<u8> {
        let mut enc =
            flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::default());
        std::io::Write::write_all(&mut enc, payload).unwrap();
        let compressed = enc.finish().unwrap();
        let mut zip = stored_zip("zero-sail.exe", &compressed);
        let cd_offset =
            u32::from_le_bytes(zip[zip.len() - 6..zip.len() - 2].try_into().unwrap()) as usize;
        for at in [8usize, cd_offset + 10] {
            zip[at..at + 2].copy_from_slice(&8u16.to_le_bytes());
        }
        for at in [18usize, cd_offset + 20] {
            zip[at..at + 4].copy_from_slice(&(compressed.len() as u32).to_le_bytes());
        }
        for at in [22usize, cd_offset + 24] {
            zip[at..at + 4].copy_from_slice(&claimed_uncomp.to_le_bytes());
        }
        zip
    }

    fn patch_central_uncomp(zip: &mut [u8], uncomp: u32) {
        let cd_offset =
            u32::from_le_bytes(zip[zip.len() - 6..zip.len() - 2].try_into().unwrap()) as usize;
        zip[cd_offset + 24..cd_offset + 28].copy_from_slice(&uncomp.to_le_bytes());
    }

    #[test]
    fn zip_entry_rejects_implausible_and_over_cap_sizes() {
        // The zip64 sentinel and zero no longer skip the length check.
        let mut zip = stored_zip("zero-sail.exe", b"MZ-data");
        patch_central_uncomp(&mut zip, u32::MAX);
        let err = extract_zip_entry(&zip, "zero-sail.exe").unwrap_err();
        assert!(err.contains("implausible"), "{err}");
        let mut zip = stored_zip("zero-sail.exe", b"MZ-data");
        patch_central_uncomp(&mut zip, 0);
        let err = extract_zip_entry(&zip, "zero-sail.exe").unwrap_err();
        assert!(err.contains("implausible"), "{err}");

        // Honest header over the cap: refused before allocating.
        let zip = deflated_zip(&vec![b'a'; 1000], 1000);
        let err = extract_zip_entry_capped(&zip, "zero-sail.exe", 16).unwrap_err();
        assert!(err.contains("exceeds the 16-byte limit"), "{err}");

        // Lying header (claims 4, inflates to 1000): capped during
        // decode, then the unconditional exact-length check fires.
        let zip = deflated_zip(&vec![b'a'; 1000], 4);
        let err = extract_zip_entry(&zip, "zero-sail.exe").unwrap_err();
        assert!(err.contains("expected 4"), "{err}");

        // And an honest entry still extracts exactly.
        let zip = deflated_zip(b"MZ-honest", 9);
        assert_eq!(
            extract_zip_entry(&zip, "zero-sail.exe").unwrap(),
            b"MZ-honest"
        );
    }

    #[test]
    fn asset_download_limit_bounds() {
        assert_eq!(asset_download_limit(0).unwrap(), MAX_ASSET_UNKNOWN_BYTES);
        assert_eq!(asset_download_limit(123).unwrap(), 123);
        assert_eq!(
            asset_download_limit(MAX_ASSET_BYTES).unwrap(),
            MAX_ASSET_BYTES
        );
        let err = asset_download_limit(MAX_ASSET_BYTES + 1).unwrap_err();
        assert!(err.contains("exceeds the"), "{err}");
        assert!(err.contains(&MAX_ASSET_BYTES.to_string()), "{err}");
    }

    #[test]
    fn swap_plan_renames_install_and_places_new_exe() {
        let dir = std::env::temp_dir().join(format!(
            "zero-sail-swap-test-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let install = dir.join("zero-sail.exe");
        let staged = dir.join("zero-sail.exe.new");
        std::fs::write(&install, b"old exe").unwrap();
        std::fs::write(&staged, b"new exe").unwrap();
        let plan = SwapPlan::new(&install, &staged);
        assert_eq!(plan.backup_exe, dir.join("zero-sail.exe.old"));
        plan.apply().unwrap();
        assert_eq!(std::fs::read(&install).unwrap(), b"new exe");
        assert_eq!(std::fs::read(&plan.backup_exe).unwrap(), b"old exe");
        assert!(!staged.exists());
        // A second swap replaces the stale backup.
        std::fs::write(&staged, b"newer exe").unwrap();
        plan.apply().unwrap();
        assert_eq!(std::fs::read(&install).unwrap(), b"newer exe");
        assert_eq!(std::fs::read(&plan.backup_exe).unwrap(), b"new exe");
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn swap_scratch(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "zero-sail-swap-{tag}-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn swap_plan_recovers_backup_when_install_missing_then_swaps() {
        // Interrupted earlier swap: install gone, .old backup present,
        // new exe staged. apply() must restore the backup first and
        // then complete the swap (final = new, backup = old again).
        let dir = swap_scratch("recover");
        let install = dir.join("zero-sail.exe");
        let staged = dir.join("zero-sail.exe.new");
        std::fs::write(dir.join("zero-sail.exe.old"), b"old exe").unwrap();
        std::fs::write(&staged, b"new exe").unwrap();
        let plan = SwapPlan::new(&install, &staged);
        plan.apply().unwrap();
        assert_eq!(std::fs::read(&install).unwrap(), b"new exe");
        assert_eq!(std::fs::read(&plan.backup_exe).unwrap(), b"old exe");
        assert!(!staged.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn swap_plan_recover_backup_is_noop_when_both_present() {
        // Normal post-update state: install and .old both exist and
        // recovery must not touch either.
        let dir = swap_scratch("recover-noop");
        let install = dir.join("zero-sail.exe");
        let staged = dir.join("zero-sail.exe.new");
        std::fs::write(&install, b"current exe").unwrap();
        std::fs::write(dir.join("zero-sail.exe.old"), b"previous exe").unwrap();
        std::fs::write(&staged, b"new exe").unwrap();
        let plan = SwapPlan::new(&install, &staged);
        plan.recover_backup().unwrap();
        assert_eq!(std::fs::read(&install).unwrap(), b"current exe");
        assert_eq!(std::fs::read(&plan.backup_exe).unwrap(), b"previous exe");
        assert_eq!(std::fs::read(&staged).unwrap(), b"new exe");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn swap_plan_missing_install_error_names_manual_restore() {
        // Nothing to recover: the error must tell the user how to
        // restore by hand instead of a bare "missing".
        let dir = swap_scratch("recover-none");
        let install = dir.join("zero-sail.exe");
        let staged = dir.join("zero-sail.exe.new");
        std::fs::write(&staged, b"new exe").unwrap();
        let plan = SwapPlan::new(&install, &staged);
        let err = plan.apply().unwrap_err();
        assert!(err.contains("is missing"), "{err}");
        assert!(err.contains("rename"), "{err}");
        assert!(err.contains("manually"), "{err}");
        assert!(err.contains("zero-sail.exe.old"), "{err}");
        assert!(!install.exists());
        assert_eq!(std::fs::read(&staged).unwrap(), b"new exe");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn swap_plan_stale_backup_dir_fails_without_touching_install() {
        // A stale `.old` that cannot be removed aborts the swap with
        // both the installed and staged exes untouched.
        let dir = swap_scratch("stale-dir");
        let install = dir.join("zero-sail.exe");
        let staged = dir.join("zero-sail.exe.new");
        std::fs::write(&install, b"old exe").unwrap();
        std::fs::write(&staged, b"new exe").unwrap();
        std::fs::create_dir(dir.join("zero-sail.exe.old")).unwrap();
        let plan = SwapPlan::new(&install, &staged);
        let err = plan.apply().unwrap_err();
        assert!(err.contains("stale backup"), "{err}");
        assert_eq!(std::fs::read(&install).unwrap(), b"old exe");
        assert_eq!(std::fs::read(&staged).unwrap(), b"new exe");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn swap_plan_cross_name_forward_no_preexisting_target() {
        let dir = swap_scratch("cross-fwd-clean");
        let source = dir.join("zero-sail.exe");
        let target = dir.join("zerosail.exe");
        let staged = dir.join("zerosail.exe.new");
        std::fs::write(&source, b"old legacy").unwrap();
        std::fs::write(&staged, b"new canonical").unwrap();
        let plan = SwapPlan::with_target(&source, &target, &staged, None);
        assert_eq!(plan.source_exe, source);
        assert_eq!(plan.target_exe, target);
        assert_eq!(plan.backup_exe, dir.join("zero-sail.exe.old"));
        assert_eq!(plan.displaced_backup_exe, dir.join("zerosail.exe.old"));
        plan.apply().unwrap();
        assert_eq!(std::fs::read(&target).unwrap(), b"new canonical");
        assert!(!source.exists());
        assert_eq!(std::fs::read(&plan.backup_exe).unwrap(), b"old legacy");
        assert!(!plan.displaced_backup_exe.exists());
        assert!(!staged.exists());
        // Single-use (spec §2.6): a second apply of the consumed
        // cross-name plan fails without resurrecting the old name.
        std::fs::write(&staged, b"new canonical").unwrap();
        let err = plan.apply().unwrap_err();
        assert!(err.contains("is missing"), "{err}");
        assert!(err.contains("manually"), "{err}");
        assert!(err.contains("zero-sail.exe.old"), "{err}");
        assert!(!source.exists());
        assert_eq!(std::fs::read(&target).unwrap(), b"new canonical");
        assert_eq!(std::fs::read(&plan.backup_exe).unwrap(), b"old legacy");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn swap_plan_cross_name_forward_displaces_preexisting_target() {
        let dir = swap_scratch("cross-fwd-displace");
        let source = dir.join("zero-sail.exe");
        let target = dir.join("zerosail.exe");
        let staged = dir.join("zerosail.exe.new");
        std::fs::write(&source, b"old legacy").unwrap();
        std::fs::write(&target, b"old canonical").unwrap();
        std::fs::write(dir.join("zero-sail.exe.old"), b"stale backup").unwrap();
        std::fs::write(dir.join("zerosail.exe.old"), b"stale displaced").unwrap();
        std::fs::write(&staged, b"new canonical").unwrap();
        let plan = SwapPlan::with_target(&source, &target, &staged, None);
        assert!(plan.describe().contains("zerosail.exe.old"));
        plan.apply().unwrap();
        assert_eq!(std::fs::read(&target).unwrap(), b"new canonical");
        assert!(!source.exists());
        assert_eq!(std::fs::read(&plan.backup_exe).unwrap(), b"old legacy");
        assert_eq!(
            std::fs::read(&plan.displaced_backup_exe).unwrap(),
            b"old canonical"
        );
        assert!(!staged.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn swap_plan_cross_name_reverse_no_preexisting_target() {
        let dir = swap_scratch("cross-rev-clean");
        let source = dir.join("zerosail.exe");
        let target = dir.join("zero-sail.exe");
        let staged = dir.join("zero-sail.exe.new");
        std::fs::write(&source, b"old canonical").unwrap();
        std::fs::write(&staged, b"new legacy").unwrap();
        let plan = SwapPlan::with_target(&source, &target, &staged, None);
        assert_eq!(plan.backup_exe, dir.join("zerosail.exe.old"));
        assert_eq!(plan.displaced_backup_exe, dir.join("zero-sail.exe.old"));
        plan.apply().unwrap();
        assert_eq!(std::fs::read(&target).unwrap(), b"new legacy");
        assert!(!source.exists());
        assert_eq!(std::fs::read(&plan.backup_exe).unwrap(), b"old canonical");
        assert!(!plan.displaced_backup_exe.exists());
        assert!(!staged.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn swap_plan_cross_name_reverse_displaces_preexisting_target() {
        let dir = swap_scratch("cross-rev-displace");
        let source = dir.join("zerosail.exe");
        let target = dir.join("zero-sail.exe");
        let staged = dir.join("zero-sail.exe.new");
        std::fs::write(&source, b"old canonical").unwrap();
        std::fs::write(&target, b"old legacy").unwrap();
        std::fs::write(dir.join("zerosail.exe.old"), b"stale backup").unwrap();
        std::fs::write(dir.join("zero-sail.exe.old"), b"stale displaced").unwrap();
        std::fs::write(&staged, b"new legacy").unwrap();
        let plan = SwapPlan::with_target(&source, &target, &staged, None);
        plan.apply().unwrap();
        assert_eq!(std::fs::read(&target).unwrap(), b"new legacy");
        assert!(!source.exists());
        assert_eq!(std::fs::read(&plan.backup_exe).unwrap(), b"old canonical");
        assert_eq!(
            std::fs::read(&plan.displaced_backup_exe).unwrap(),
            b"old legacy"
        );
        assert!(!staged.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn swap_plan_recover_backup_cross_noop_when_target_present() {
        // W-1 guard: the normal post-migration state (source absent,
        // backup present, target present) must not resurrect the
        // old name next to the new exe.
        let dir = swap_scratch("cross-recover-noop");
        let source = dir.join("zero-sail.exe");
        let target = dir.join("zerosail.exe");
        let staged = dir.join("zerosail.exe.new");
        std::fs::write(&target, b"new canonical").unwrap();
        std::fs::write(dir.join("zero-sail.exe.old"), b"old legacy").unwrap();
        std::fs::write(dir.join("zerosail.exe.old"), b"old canonical").unwrap();
        std::fs::write(&staged, b"staged exe").unwrap();
        let plan = SwapPlan::with_target(&source, &target, &staged, None);
        plan.recover_backup().unwrap();
        assert!(!source.exists());
        assert_eq!(std::fs::read(&target).unwrap(), b"new canonical");
        assert_eq!(std::fs::read(&plan.backup_exe).unwrap(), b"old legacy");
        assert_eq!(
            std::fs::read(&plan.displaced_backup_exe).unwrap(),
            b"old canonical"
        );
        assert_eq!(std::fs::read(&staged).unwrap(), b"staged exe");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn swap_plan_recover_backup_cross_restores_source_and_target_when_both_missing() {
        // Step-3 crash window: both runnable names absent, both
        // `.old` backups present => recover restores both.
        let dir = swap_scratch("cross-recover-both");
        let source = dir.join("zero-sail.exe");
        let target = dir.join("zerosail.exe");
        let staged = dir.join("zerosail.exe.new");
        std::fs::write(dir.join("zero-sail.exe.old"), b"old legacy").unwrap();
        std::fs::write(dir.join("zerosail.exe.old"), b"old canonical").unwrap();
        std::fs::write(&staged, b"staged exe").unwrap();
        let plan = SwapPlan::with_target(&source, &target, &staged, None);
        plan.recover_backup().unwrap();
        assert_eq!(std::fs::read(&source).unwrap(), b"old legacy");
        assert_eq!(std::fs::read(&target).unwrap(), b"old canonical");
        assert!(!plan.backup_exe.exists());
        assert!(!plan.displaced_backup_exe.exists());
        assert_eq!(std::fs::read(&staged).unwrap(), b"staged exe");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn swap_plan_cross_aborts_untouched_when_source_backup_unremovable() {
        let dir = swap_scratch("cross-stale-source");
        let source = dir.join("zero-sail.exe");
        let target = dir.join("zerosail.exe");
        let staged = dir.join("zerosail.exe.new");
        std::fs::write(&source, b"old legacy").unwrap();
        std::fs::write(&target, b"old canonical").unwrap();
        std::fs::write(&staged, b"new canonical").unwrap();
        std::fs::create_dir(dir.join("zero-sail.exe.old")).unwrap();
        let plan = SwapPlan::with_target(&source, &target, &staged, None);
        let err = plan.apply().unwrap_err();
        assert!(err.contains("stale backup"), "{err}");
        assert!(err.contains("zero-sail.exe.old"), "{err}");
        assert_eq!(std::fs::read(&source).unwrap(), b"old legacy");
        assert_eq!(std::fs::read(&target).unwrap(), b"old canonical");
        assert_eq!(std::fs::read(&staged).unwrap(), b"new canonical");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn swap_plan_cross_aborts_untouched_when_target_backup_unremovable() {
        let dir = swap_scratch("cross-stale-target");
        let source = dir.join("zero-sail.exe");
        let target = dir.join("zerosail.exe");
        let staged = dir.join("zerosail.exe.new");
        std::fs::write(&source, b"old legacy").unwrap();
        std::fs::write(&target, b"old canonical").unwrap();
        std::fs::write(&staged, b"new canonical").unwrap();
        std::fs::create_dir(dir.join("zerosail.exe.old")).unwrap();
        let plan = SwapPlan::with_target(&source, &target, &staged, None);
        let err = plan.apply().unwrap_err();
        assert!(err.contains("stale backup"), "{err}");
        assert!(err.contains("zerosail.exe.old"), "{err}");
        assert_eq!(std::fs::read(&source).unwrap(), b"old legacy");
        assert_eq!(std::fs::read(&target).unwrap(), b"old canonical");
        assert_eq!(std::fs::read(&staged).unwrap(), b"new canonical");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn swap_plan_cross_rollback_on_promote_failure_restores_both() {
        let dir = swap_scratch("cross-promote-fail");
        let source = dir.join("zero-sail.exe");
        let target = dir.join("zerosail.exe");
        let staged = dir.join("zerosail.exe.new");
        std::fs::write(&source, b"old legacy").unwrap();
        std::fs::write(&target, b"old canonical").unwrap();
        std::fs::write(&staged, b"new canonical").unwrap();
        let plan = SwapPlan::with_target(&source, &target, &staged, None);
        let renamer = |from: &Path, to: &Path| {
            if from == staged.as_path() && to == target.as_path() {
                Err(std::io::Error::new(
                    std::io::ErrorKind::BrokenPipe,
                    "injected promotion failure",
                ))
            } else {
                std::fs::rename(from, to)
            }
        };
        let err = plan.apply_inner(&renamer).unwrap_err();
        assert!(err.contains("cannot place the new exe"), "{err}");
        assert!(err.contains("restored"), "{err}");
        assert_eq!(std::fs::read(&source).unwrap(), b"old legacy");
        assert_eq!(std::fs::read(&target).unwrap(), b"old canonical");
        assert_eq!(std::fs::read(&staged).unwrap(), b"new canonical");
        assert!(!plan.backup_exe.exists());
        assert!(!plan.displaced_backup_exe.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn swap_plan_cross_rollback_on_source_move_failure_restores_target() {
        // Source-first order: failing the source move means the
        // target was never displaced and stays exactly as it was.
        let dir = swap_scratch("cross-source-move-fail");
        let source = dir.join("zero-sail.exe");
        let target = dir.join("zerosail.exe");
        let staged = dir.join("zerosail.exe.new");
        std::fs::write(&source, b"old legacy").unwrap();
        std::fs::write(&target, b"old canonical").unwrap();
        std::fs::write(&staged, b"new canonical").unwrap();
        let plan = SwapPlan::with_target(&source, &target, &staged, None);
        let backup = plan.backup_exe.clone();
        let renamer = |from: &Path, to: &Path| {
            if from == source.as_path() && to == backup.as_path() {
                Err(std::io::Error::new(
                    std::io::ErrorKind::BrokenPipe,
                    "injected source move failure",
                ))
            } else {
                std::fs::rename(from, to)
            }
        };
        let err = plan.apply_inner(&renamer).unwrap_err();
        assert!(err.contains("cannot move"), "{err}");
        assert_eq!(std::fs::read(&source).unwrap(), b"old legacy");
        assert_eq!(std::fs::read(&target).unwrap(), b"old canonical");
        assert_eq!(std::fs::read(&staged).unwrap(), b"new canonical");
        assert!(!plan.backup_exe.exists());
        assert!(!plan.displaced_backup_exe.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn swap_plan_cross_rollback_failure_names_both_manual_restores() {
        // Promotion and both rollback restores fail: the error names
        // both manual renames, source first, matching the on-disk
        // state (both originals still at their `.old` paths).
        let dir = swap_scratch("cross-rollback-fail");
        let source = dir.join("zero-sail.exe");
        let target = dir.join("zerosail.exe");
        let staged = dir.join("zerosail.exe.new");
        std::fs::write(&source, b"old legacy").unwrap();
        std::fs::write(&target, b"old canonical").unwrap();
        std::fs::write(&staged, b"new canonical").unwrap();
        let plan = SwapPlan::with_target(&source, &target, &staged, None);
        let backup = plan.backup_exe.clone();
        let displaced_backup = plan.displaced_backup_exe.clone();
        let renamer = |from: &Path, to: &Path| {
            let promote = from == staged.as_path() && to == target.as_path();
            let restore_source = from == backup.as_path() && to == source.as_path();
            let restore_target = from == displaced_backup.as_path() && to == target.as_path();
            if promote || restore_source || restore_target {
                Err(std::io::Error::new(
                    std::io::ErrorKind::BrokenPipe,
                    "injected rename failure",
                ))
            } else {
                std::fs::rename(from, to)
            }
        };
        let err = plan.apply_inner(&renamer).unwrap_err();
        let source_manual = format!(
            "rename {} to {} manually",
            plan.backup_exe.display(),
            plan.source_exe.display()
        );
        let target_manual = format!(
            "rename {} to {} manually",
            plan.displaced_backup_exe.display(),
            plan.target_exe.display()
        );
        assert!(err.contains(&source_manual), "{err}");
        assert!(err.contains(&target_manual), "{err}");
        assert!(
            err.find(&source_manual).unwrap() < err.find(&target_manual).unwrap(),
            "{err}"
        );
        assert!(!source.exists());
        assert_eq!(std::fs::read(&plan.backup_exe).unwrap(), b"old legacy");
        assert!(!target.exists());
        assert_eq!(
            std::fs::read(&plan.displaced_backup_exe).unwrap(),
            b"old canonical"
        );
        assert_eq!(std::fs::read(&staged).unwrap(), b"new canonical");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn swap_plan_cross_post_swap_hash_mismatch_rolls_back_both() {
        let dir = swap_scratch("cross-post-hash");
        let source = dir.join("zero-sail.exe");
        let target = dir.join("zerosail.exe");
        let staged = dir.join("zerosail.exe.new");
        std::fs::write(&source, b"old legacy").unwrap();
        std::fs::write(&target, b"old canonical").unwrap();
        std::fs::write(&staged, b"new canonical").unwrap();
        // Companion (spec row 11): a wrong digest fails the
        // pre-promotion check with nothing moved.
        let wrong = SwapPlan::with_target(
            &source,
            &target,
            &staged,
            Some(sha256_hex(b"different bytes")),
        );
        let err = wrong.apply().unwrap_err();
        assert!(err.contains("pre-swap sha256 check"), "{err}");
        assert_eq!(std::fs::read(&source).unwrap(), b"old legacy");
        assert_eq!(std::fs::read(&target).unwrap(), b"old canonical");
        assert_eq!(std::fs::read(&staged).unwrap(), b"new canonical");
        assert!(!wrong.backup_exe.exists());
        assert!(!wrong.displaced_backup_exe.exists());
        // Post-promotion (spec row 12): the renamer lands the staged
        // file then corrupts it; the digest check quarantines the
        // bad bytes at the staged path and rolls both originals back.
        let plan = SwapPlan::with_target(
            &source,
            &target,
            &staged,
            Some(sha256_hex(b"new canonical")),
        );
        let renamer = |from: &Path, to: &Path| {
            if from == staged.as_path() && to == target.as_path() {
                std::fs::rename(from, to)?;
                std::fs::write(to, b"corrupt exe")
            } else {
                std::fs::rename(from, to)
            }
        };
        let err = plan.apply_inner(&renamer).unwrap_err();
        assert!(err.contains("post-swap sha256 check"), "{err}");
        assert_eq!(std::fs::read(&source).unwrap(), b"old legacy");
        assert_eq!(std::fs::read(&target).unwrap(), b"old canonical");
        assert_eq!(std::fs::read(&staged).unwrap(), b"corrupt exe");
        assert!(!plan.backup_exe.exists());
        assert!(!plan.displaced_backup_exe.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn swap_plan_with_target_different_directory_refused_untouched() {
        let dir_a = swap_scratch("cross-dir-a");
        let dir_b = swap_scratch("cross-dir-b");
        let source = dir_a.join("zero-sail.exe");
        let target = dir_b.join("zerosail.exe");
        let staged = dir_a.join("zerosail.exe.new");
        std::fs::write(&source, b"old legacy").unwrap();
        std::fs::write(&target, b"old canonical").unwrap();
        std::fs::write(&staged, b"new canonical").unwrap();
        let plan = SwapPlan::with_target(&source, &target, &staged, None);
        let err = plan.apply().unwrap_err();
        assert!(err.contains("different directory"), "{err}");
        assert_eq!(std::fs::read(&source).unwrap(), b"old legacy");
        assert_eq!(std::fs::read(&target).unwrap(), b"old canonical");
        assert_eq!(std::fs::read(&staged).unwrap(), b"new canonical");
        assert!(!dir_a.join("zero-sail.exe.old").exists());
        assert!(!dir_b.join("zerosail.exe.old").exists());
        let _ = std::fs::remove_dir_all(&dir_a);
        let _ = std::fs::remove_dir_all(&dir_b);
    }

    /// In-memory source: releases plus asset bytes by name.
    struct StaticSource {
        releases: Vec<Release>,
        downloads: HashMap<String, Vec<u8>>,
    }

    impl ReleaseSource for StaticSource {
        fn releases(&self) -> Result<Vec<Release>, String> {
            Ok(self.releases.clone())
        }

        fn download(&self, asset: &Asset) -> Result<Vec<u8>, String> {
            self.downloads
                .get(&asset.name)
                .cloned()
                .ok_or_else(|| format!("no fixture for {}", asset.name))
        }
    }

    fn update_fixture(zip: Vec<u8>, sums: String) -> StaticSource {
        let r = release(
            "v9.9.9",
            false,
            &["zero-sail-9.9.9-windows-x86_64.zip", "SHA256SUMS.txt"],
        );
        let mut downloads = HashMap::new();
        downloads.insert("zero-sail-9.9.9-windows-x86_64.zip".to_string(), zip);
        downloads.insert("SHA256SUMS.txt".to_string(), sums.into_bytes());
        StaticSource {
            releases: vec![r],
            downloads,
        }
    }

    #[test]
    fn update_flow_verifies_and_swaps() {
        let exe = b"MZ-new-launcher-binary".to_vec();
        let zip = stored_zip("zero-sail.exe", &exe);
        let sums = format!("{}  zero-sail-9.9.9-windows-x86_64.zip\n", sha256_hex(&zip));
        let source = update_fixture(zip, sums);
        let dir = std::env::temp_dir().join(format!(
            "zero-sail-update-flow-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let install = dir.join("zero-sail.exe");
        std::fs::write(&install, b"MZ-old").unwrap();

        let result = perform_update(&source, &v("0.1.0"), true, &install).unwrap();
        match result {
            UpdateResult::Updated { from, to, plan } => {
                assert_eq!(from, v("0.1.0"));
                assert_eq!(to, v("9.9.9"));
                assert_eq!(std::fs::read(&install).unwrap(), exe);
                assert_eq!(std::fs::read(&plan.backup_exe).unwrap(), b"MZ-old");
            }
            UpdateResult::UpToDate { .. } => panic!("expected an update"),
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn update_flow_aborts_on_checksum_mismatch_without_touching_the_exe() {
        let zip = stored_zip("zero-sail.exe", b"MZ-new");
        let sums = format!(
            "{}  zero-sail-9.9.9-windows-x86_64.zip\n",
            sha256_hex(b"something else")
        );
        let source = update_fixture(zip, sums);
        let dir = std::env::temp_dir().join(format!(
            "zero-sail-update-badsum-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let install = dir.join("zero-sail.exe");
        std::fs::write(&install, b"MZ-old").unwrap();

        let err = perform_update(&source, &v("0.1.0"), true, &install).unwrap_err();
        assert!(err.contains("sha256 mismatch"), "{err}");
        assert_eq!(std::fs::read(&install).unwrap(), b"MZ-old");
        assert!(!dir.join("zero-sail.exe.old").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn update_flow_is_a_no_op_when_current_is_newest() {
        let source = update_fixture(Vec::new(), String::new());
        let dir = std::env::temp_dir().join(format!(
            "zero-sail-update-noop-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let install = dir.join("zero-sail.exe");
        std::fs::write(&install, b"MZ-old").unwrap();
        match perform_update(&source, &v("9.9.9"), true, &install).unwrap() {
            UpdateResult::UpToDate { current, latest } => {
                assert_eq!(current, v("9.9.9"));
                assert_eq!(latest, v("9.9.9"));
            }
            UpdateResult::Updated { .. } => panic!("nothing newer than 9.9.9"),
        }
        assert_eq!(std::fs::read(&install).unwrap(), b"MZ-old");
        let _ = std::fs::remove_dir_all(&dir);
    }

    // --- Release-signing wiring (src/signing.rs) ---------------------
    // Throwaway keys generated in-test; the shipped placeholder pins are
    // never replaced by test keys. `perform_update_with_pins` exercises
    // the pinned (fail-closed) phase.

    /// Sign `sums` with a fresh throwaway Ed25519 key; returns the
    /// pin (base64 public key) and the detached signature bytes.
    fn sign_test_sums(sums: &[u8]) -> (String, Vec<u8>) {
        use minisign::{sign, KeyAlgorithm, KeyPair};
        let KeyPair { pk, sk } =
            KeyPair::generate_unencrypted_keypair(KeyAlgorithm::Ed25519).unwrap();
        let pin = pk.to_base64();
        let sig = sign(None, &sk, std::io::Cursor::new(sums), None, None)
            .unwrap()
            .to_string();
        (pin, sig.into_bytes())
    }

    fn update_fixture_with_sig(zip: Vec<u8>, sums: String, sig: Vec<u8>) -> StaticSource {
        let r = release(
            "v9.9.9",
            false,
            &[
                "zero-sail-9.9.9-windows-x86_64.zip",
                "SHA256SUMS.txt",
                "SHA256SUMS.txt.minisig",
            ],
        );
        let mut downloads = HashMap::new();
        downloads.insert("zero-sail-9.9.9-windows-x86_64.zip".to_string(), zip);
        downloads.insert("SHA256SUMS.txt".to_string(), sums.into_bytes());
        downloads.insert("SHA256SUMS.txt.minisig".to_string(), sig);
        StaticSource {
            releases: vec![r],
            downloads,
        }
    }

    fn signed_fixture() -> (StaticSource, String, Vec<u8>) {
        let zip = stored_zip("zero-sail.exe", b"MZ-signed-new");
        let sums = format!("{}  zero-sail-9.9.9-windows-x86_64.zip\n", sha256_hex(&zip));
        let (pin, sig) = sign_test_sums(sums.as_bytes());
        let source = update_fixture_with_sig(zip, sums, sig.clone());
        (source, pin, sig)
    }

    fn signed_install(tag: &str) -> (PathBuf, PathBuf) {
        let dir = swap_scratch(tag);
        let install = dir.join("zero-sail.exe");
        std::fs::write(&install, b"MZ-old").unwrap();
        (dir, install)
    }

    #[test]
    fn pinned_mode_valid_signature_updates() {
        let (source, pin, _) = signed_fixture();
        let (dir, install) = signed_install("pinned-valid");
        match perform_update_with_pins(&source, &v("0.1.0"), true, &install, &[&pin, ""]).unwrap() {
            UpdateResult::Updated { to, .. } => assert_eq!(to, v("9.9.9")),
            UpdateResult::UpToDate { .. } => panic!("expected an update"),
        }
        assert_eq!(std::fs::read(&install).unwrap(), b"MZ-signed-new");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn pinned_mode_missing_signature_is_refused_without_touching_the_exe() {
        // Unsigned fixture (no .minisig asset at all) under a real pin.
        let zip = stored_zip("zero-sail.exe", b"MZ-new");
        let sums = format!("{}  zero-sail-9.9.9-windows-x86_64.zip\n", sha256_hex(&zip));
        let (pin, _) = sign_test_sums(sums.as_bytes());
        let source = update_fixture(zip, sums);
        let (dir, install) = signed_install("pinned-missing");
        let err = perform_update_with_pins(&source, &v("0.1.0"), true, &install, &[&pin, ""])
            .unwrap_err();
        assert!(err.contains("missing-sig"), "{err}");
        assert_eq!(std::fs::read(&install).unwrap(), b"MZ-old");
        assert!(!dir.join("zero-sail.exe.old").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn pinned_mode_tampered_sums_are_refused_as_bad_sig() {
        // Signature is over the honest sums; the served sums gain a
        // trailing comment (checksum would still pass, so only the
        // signature over the exact bytes can catch this).
        let (source, pin, _) = signed_fixture();
        let mut source = source;
        source
            .downloads
            .get_mut("SHA256SUMS.txt")
            .unwrap()
            .extend_from_slice(b"# tampered\n");
        let (dir, install) = signed_install("pinned-bad");
        let err = perform_update_with_pins(&source, &v("0.1.0"), true, &install, &[&pin, ""])
            .unwrap_err();
        assert!(err.contains("bad-sig"), "{err}");
        assert_eq!(std::fs::read(&install).unwrap(), b"MZ-old");
        assert!(!dir.join("zero-sail.exe.old").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn pinned_mode_wrong_key_is_refused() {
        let (source, _, _) = signed_fixture();
        let (other_pin, _) = sign_test_sums(b"unrelated sums");
        let (dir, install) = signed_install("pinned-wrongkey");
        let err = perform_update_with_pins(&source, &v("0.1.0"), true, &install, &[&other_pin, ""])
            .unwrap_err();
        assert!(err.contains("wrong-key"), "{err}");
        assert_eq!(std::fs::read(&install).unwrap(), b"MZ-old");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn placeholder_mode_proceeds_without_signature() {
        // The shipped pins are placeholders: an unsigned release updates
        // checksum-only, exactly as before signing existed.
        let zip = stored_zip("zero-sail.exe", b"MZ-unsigned-new");
        let sums = format!("{}  zero-sail-9.9.9-windows-x86_64.zip\n", sha256_hex(&zip));
        let source = update_fixture(zip, sums);
        let (dir, install) = signed_install("placeholder");
        match perform_update(&source, &v("0.1.0"), true, &install).unwrap() {
            UpdateResult::Updated { to, .. } => assert_eq!(to, v("9.9.9")),
            UpdateResult::UpToDate { .. } => panic!("expected an update"),
        }
        assert_eq!(std::fs::read(&install).unwrap(), b"MZ-unsigned-new");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn extract_preference_and_target_resolution_table() {
        // Preference: the first existing entry wins, independent of
        // the order entries appear in the archive.
        let dual = stored_zip_multi(&[
            ("zero-sail.exe", b"MZ-legacy-entry"),
            ("zerosail.exe", b"MZ-canonical-entry"),
        ]);
        let (bytes, entry_name) =
            extract_preferred(&dual, &[CANONICAL_EXE_NAME, LEGACY_EXE_NAME]).unwrap();
        assert_eq!(bytes, b"MZ-canonical-entry");
        assert_eq!(entry_name, "zerosail.exe");

        let legacy_only = stored_zip_multi(&[("zero-sail.exe", b"MZ-legacy-entry")]);
        let (bytes, entry_name) =
            extract_preferred(&legacy_only, &[CANONICAL_EXE_NAME, LEGACY_EXE_NAME]).unwrap();
        assert_eq!(bytes, b"MZ-legacy-entry");
        assert_eq!(entry_name, "zero-sail.exe");

        let neither = stored_zip_multi(&[("other.exe", b"MZ-other")]);
        let err = extract_preferred(&neither, &[CANONICAL_EXE_NAME, LEGACY_EXE_NAME]).unwrap_err();
        assert!(err.contains("not found"), "{err}");

        // Present-but-invalid preferred entry: hard error, no
        // fallback to the valid legacy entry. Patch the canonical
        // entry's claimed uncompressed size to 0 (implausible).
        let mut zip = stored_zip_multi(&[
            ("zero-sail.exe", b"MZ-legacy-entry"),
            ("zerosail.exe", b"MZ-canonical-entry"),
        ]);
        let cd_offset =
            u32::from_le_bytes(zip[zip.len() - 6..zip.len() - 2].try_into().unwrap()) as usize;
        let mut at = cd_offset;
        let mut patched = false;
        while zip.get(at..at + 4) == Some(SIG_CENTRAL) {
            let name_len = u16_at(&zip, at + 28).unwrap() as usize;
            let extra_len = u16_at(&zip, at + 30).unwrap() as usize;
            let comment_len = u16_at(&zip, at + 32).unwrap() as usize;
            let entry = String::from_utf8_lossy(&zip[at + 46..at + 46 + name_len]).into_owned();
            if entry == "zerosail.exe" {
                zip[at + 24..at + 28].copy_from_slice(&0u32.to_le_bytes());
                patched = true;
            }
            at += 46 + name_len + extra_len + comment_len;
        }
        assert!(patched);
        let err = extract_preferred(&zip, &[CANONICAL_EXE_NAME, LEGACY_EXE_NAME]).unwrap_err();
        assert!(err.contains("implausible"), "{err}");

        // Target resolution table (spec §2.2).
        let dir = PathBuf::from("some-dir");
        // Forward and reverse cross-name.
        assert_eq!(
            resolve_target_exe(&dir.join("zero-sail.exe"), "zerosail.exe"),
            dir.join("zerosail.exe")
        );
        assert_eq!(
            resolve_target_exe(&dir.join("zerosail.exe"), "zero-sail.exe"),
            dir.join("zero-sail.exe")
        );
        // Same name returns the running path verbatim.
        assert_eq!(
            resolve_target_exe(&dir.join("zero-sail.exe"), "zero-sail.exe"),
            dir.join("zero-sail.exe")
        );
        // Custom running names are preserved, whatever the entry.
        assert_eq!(
            resolve_target_exe(&dir.join("my-copy.exe"), "zerosail.exe"),
            dir.join("my-copy.exe")
        );
        assert_eq!(
            resolve_target_exe(&dir.join("ZERO-SAIL (1).exe"), "zerosail.exe"),
            dir.join("ZERO-SAIL (1).exe")
        );
        // Casing: same-name preserves on-disk casing; cross-name
        // uses the canonical lowercase entry name.
        assert_eq!(
            resolve_target_exe(&dir.join("ZERO-SAIL.EXE"), "zero-sail.exe"),
            dir.join("ZERO-SAIL.EXE")
        );
        assert_eq!(
            resolve_target_exe(&dir.join("ZERO-SAIL.EXE"), "zerosail.exe"),
            dir.join("zerosail.exe")
        );
        // Unknown entry names never rename.
        assert_eq!(
            resolve_target_exe(&dir.join("zero-sail.exe"), "other.exe"),
            dir.join("zero-sail.exe")
        );
        // No file name resolves to itself.
        assert_eq!(
            resolve_target_exe(Path::new(".."), "zerosail.exe"),
            PathBuf::from("..")
        );

        // Perform-level: a non-MZ preferred entry refuses without
        // falling back to the valid legacy entry, touching nothing.
        let zip = stored_zip_multi(&[
            ("zero-sail.exe", b"MZ-legacy-valid"),
            ("zerosail.exe", b"NOPE-not-a-pe"),
        ]);
        let sums = format!("{}  zero-sail-9.9.9-windows-x86_64.zip\n", sha256_hex(&zip));
        let source = update_fixture(zip, sums);
        let dir = swap_scratch("cross-nonmz");
        let install = dir.join("zero-sail.exe");
        std::fs::write(&install, b"MZ-old").unwrap();
        let err = perform_update(&source, &v("0.1.0"), true, &install).unwrap_err();
        assert!(err.contains("zerosail.exe"), "{err}");
        assert!(err.contains("not a Windows PE"), "{err}");
        assert_eq!(std::fs::read(&install).unwrap(), b"MZ-old");
        assert!(!dir.join("zerosail.exe").exists());
        assert!(!dir.join("zero-sail.exe.old").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
