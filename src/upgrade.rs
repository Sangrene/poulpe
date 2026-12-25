//! `poulpe upgrade` — self-update the currently installed `poulpe` binary from GitHub Releases.
//!
//! Mirrors `install.sh`: downloads the platform archive + `.sha256` checksum from GitHub Releases
//! (using `ureq` directly, with automatic fallback to `gh release download` for private repos),
//! verifies the SHA-256 checksum in pure Rust, sanity-checks the extracted binary, and atomically
//! replaces the installed executable.

use crate::agents::which_bin;
use anyhow::{Context, Result, bail};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub const DEFAULT_REPO: &str = "Sangrene/poulpe";
const MAX_ARCHIVE_BYTES: u64 = 256 * 1024 * 1024;
const MAX_CHECKSUM_BYTES: u64 = 64 * 1024;
const HTTP_TIMEOUT_SECS: u64 = 120;

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Debug, Default)]
pub struct UpgradeOpts {
    /// Specific release version/tag (e.g. `0.1.0`, `v0.1.0`, or `latest`). `None` = latest.
    pub version: Option<String>,
    /// GitHub repository (`owner/repo`). Defaults to `POULPE_REPO` env var or `Sangrene/poulpe`.
    pub repo: Option<String>,
    /// Check whether an update is available without replacing the installed binary.
    pub check: bool,
    /// Reinstall even if the installed binary already matches the target release.
    pub force: bool,
    /// Override target binary path (defaults to current executable resolved through symlinks).
    pub target_bin: Option<PathBuf>,
    /// Override base download URL (for mirrors or tests; disables `gh` fallback when set).
    pub base_url: Option<String>,
}

/// Map `(os, arch)` to the GitHub Release asset stem published by `.github/workflows/release.yml`.
pub fn asset_name_for(os: &str, arch: &str) -> Result<&'static str> {
    match (os, arch) {
        ("macos", "aarch64") => Ok("poulpe-darwin-arm64"),
        ("macos", "x86_64") => Ok("poulpe-darwin-x86_64"),
        ("linux", "x86_64") => Ok("poulpe-linux-x86_64"),
        ("linux", "aarch64") => Ok("poulpe-linux-arm64"),
        _ => bail!(
            "no prebuilt poulpe for {os} {arch}: build it with `cargo install --path .`"
        ),
    }
}

pub fn current_asset_name() -> Result<&'static str> {
    asset_name_for(std::env::consts::OS, std::env::consts::ARCH)
}

/// Normalize a user-provided version into a GitHub Release tag (`latest` or `v<version>`).
pub fn normalize_tag(version: Option<&str>) -> String {
    let raw = version.map(str::trim).unwrap_or("");
    if raw.is_empty() || raw.eq_ignore_ascii_case("latest") {
        "latest".into()
    } else if raw.starts_with('v') {
        raw.to_string()
    } else {
        format!("v{raw}")
    }
}

/// Resolve the GitHub repository (`--repo` > `POULPE_REPO` > `Sangrene/poulpe`).
pub fn resolve_repo(opt: Option<&str>) -> Result<String> {
    let env_repo = std::env::var("POULPE_REPO").ok();
    let repo = opt
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| env_repo.as_deref().map(str::trim).filter(|s| !s.is_empty()))
        .unwrap_or(DEFAULT_REPO);

    let mut parts = repo.split('/');
    let owner = parts.next().unwrap_or("");
    let name = parts.next().unwrap_or("");
    let valid_part = |s: &str| {
        !s.is_empty()
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
    };
    if parts.next().is_some() || !valid_part(owner) || !valid_part(name) {
        bail!("invalid GitHub repository `{repo}` (expected `owner/repo`)");
    }
    Ok(repo.to_string())
}

/// Build the GitHub Release asset download base URL for `repo` and normalized `tag`.
pub fn download_base_url(repo: &str, tag: &str) -> String {
    if tag == "latest" {
        format!("https://github.com/{repo}/releases/latest/download")
    } else {
        format!("https://github.com/{repo}/releases/download/{tag}")
    }
}

/// Parse a `sha256sum` / `shasum -a 256` file and return the expected lowercase hex digest.
pub fn parse_sha256_file(contents: &str, expected_filename: &str) -> Result<String> {
    let mut fallback: Option<String> = None;
    let mut line_count = 0usize;

    for raw_line in contents.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        line_count += 1;
        let mut parts = line.split_whitespace();
        let Some(hash) = parts.next() else {
            continue;
        };
        if !is_valid_sha256_hex(hash) {
            continue;
        }
        let lower = hash.to_ascii_lowercase();
        let file_part = parts.next().map(|f| {
            let stripped = f.trim_start_matches('*');
            Path::new(stripped)
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or(stripped)
        });
        if file_part == Some(expected_filename) {
            return Ok(lower);
        }
        if fallback.is_none() {
            fallback = Some(lower);
        }
    }

    if line_count == 1
        && let Some(hash) = fallback
    {
        return Ok(hash);
    }
    bail!("no valid SHA-256 checksum found for `{expected_filename}`")
}

fn is_valid_sha256_hex(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Execute `poulpe upgrade`.
pub fn run_upgrade(opts: &UpgradeOpts) -> Result<Vec<String>> {
    let asset = current_asset_name()?;
    let tag = normalize_tag(opts.version.as_deref());
    let repo = resolve_repo(opts.repo.as_deref())?;
    let target_path = resolve_target_bin(opts.target_bin.as_deref())?;

    let current_version = detect_current_version(opts.target_bin.as_deref(), &target_path);
    let current_sha = sha256_file(&target_path).ok();

    let tmp = TempDirGuard::new("upgrade")?;
    let archive_name = format!("{asset}.tar.gz");
    let checksum_name = format!("{archive_name}.sha256");
    let archive_path = tmp.path().join(&archive_name);
    let checksum_path = tmp.path().join(&checksum_name);

    if let Some(base) = &opts.base_url {
        let base = base.trim_end_matches('/');
        fetch_from_base_url(base, &archive_name, &checksum_name, &archive_path, &checksum_path)?;
    } else {
        let base = download_base_url(&repo, &tag);
        if let Err(http_err) =
            download_via_http(&base, &archive_name, &checksum_name, &archive_path, &checksum_path)
        {
            download_via_gh(&repo, &tag, tmp.path(), &archive_name, &checksum_name)
                .with_context(|| format!("HTTP download failed ({http_err:#}) and gh fallback failed"))?;
        }
    }

    // Verify archive integrity against `.sha256`
    let checksum_text = fs::read_to_string(&checksum_path)
        .with_context(|| format!("failed to read checksum file {}", checksum_path.display()))?;
    let expected_sha = parse_sha256_file(&checksum_text, &archive_name)?;
    let actual_sha = sha256_file(&archive_path)?;
    if actual_sha != expected_sha {
        bail!(
            "checksum mismatch for {archive_name}: expected {expected_sha}, got {actual_sha}"
        );
    }

    // Extract archive into isolated subdirectory and verify `poulpe` binary
    let extract_dir = tmp.path().join("extract");
    fs::create_dir_all(&extract_dir)?;
    extract_tar_gz(&archive_path, &extract_dir)?;

    let extracted_bin = extract_dir.join("poulpe");
    let meta = fs::symlink_metadata(&extracted_bin).with_context(|| {
        format!("release archive `{archive_name}` did not contain a `poulpe` binary")
    })?;
    if !meta.file_type().is_file() {
        bail!("extracted `poulpe` entry in `{archive_name}` is not a regular file");
    }

    set_executable(&extracted_bin)?;
    clear_macos_quarantine(&extracted_bin);

    let new_version = probe_binary_version(&extracted_bin)?;
    let new_sha = sha256_file(&extracted_bin)?;

    if current_sha.as_deref() == Some(new_sha.as_str()) && !opts.force {
        return Ok(vec![format!(
            "{new_version} is already up to date ({tag}) at {}",
            target_path.display()
        )]);
    }

    if opts.check {
        let headline = if new_version != current_version {
            format!(
                "update available for {}: {current_version} -> {new_version} ({tag})",
                target_path.display()
            )
        } else {
            format!(
                "update available for {}: new {tag} build ({new_version}, sha256 {})",
                target_path.display(),
                &new_sha[..12]
            )
        };
        return Ok(vec![headline, "run `poulpe upgrade` to install".into()]);
    }

    replace_binary_atomically(&extracted_bin, &target_path)?;

    let summary = if new_version != current_version {
        format!(
            "upgraded {current_version} -> {new_version} ({tag}) at {}",
            target_path.display()
        )
    } else {
        format!(
            "upgraded {new_version} ({tag}, sha256 {}) at {}",
            &new_sha[..12],
            target_path.display()
        )
    };
    Ok(vec![summary])
}

fn resolve_target_bin(override_path: Option<&Path>) -> Result<PathBuf> {
    let raw = match override_path {
        Some(p) => p.to_path_buf(),
        None => std::env::current_exe()
            .context("could not determine path to current poulpe executable")?,
    };
    Ok(fs::canonicalize(&raw).unwrap_or(raw))
}

fn detect_current_version(override_path: Option<&Path>, target_path: &Path) -> String {
    if override_path.is_none() {
        return format!("poulpe {}", env!("CARGO_PKG_VERSION"));
    }
    probe_binary_version(target_path).unwrap_or_else(|_| "poulpe".into())
}

fn probe_binary_version(bin: &Path) -> Result<String> {
    let out = Command::new(bin)
        .arg("--version")
        .output()
        .with_context(|| format!("failed to run downloaded binary `{}`", bin.display()))?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
        bail!(
            "downloaded binary failed `--version` check ({}): {}",
            out.status,
            stderr
        );
    }
    let ver = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if ver.is_empty() {
        Ok("poulpe".into())
    } else {
        Ok(ver)
    }
}

fn fetch_from_base_url(
    base_url: &str,
    archive_name: &str,
    checksum_name: &str,
    archive_path: &Path,
    checksum_path: &Path,
) -> Result<()> {
    if let Some(dir) = base_url.strip_prefix("file://") {
        let dir = Path::new(dir);
        fs::copy(dir.join(archive_name), archive_path)
            .with_context(|| format!("failed to copy `{archive_name}` from {}", dir.display()))?;
        fs::copy(dir.join(checksum_name), checksum_path)
            .with_context(|| format!("failed to copy `{checksum_name}` from {}", dir.display()))?;
        return Ok(());
    }
    download_via_http(base_url, archive_name, checksum_name, archive_path, checksum_path)
}

fn download_via_http(
    base_url: &str,
    archive_name: &str,
    checksum_name: &str,
    archive_path: &Path,
    checksum_path: &Path,
) -> Result<()> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(HTTP_TIMEOUT_SECS)))
        .build()
        .into();
    let ua = format!("poulpe/{}", env!("CARGO_PKG_VERSION"));

    fetch_to_file(
        &agent,
        &ua,
        &format!("{base_url}/{archive_name}"),
        archive_path,
        MAX_ARCHIVE_BYTES,
    )?;
    fetch_to_file(
        &agent,
        &ua,
        &format!("{base_url}/{checksum_name}"),
        checksum_path,
        MAX_CHECKSUM_BYTES,
    )?;
    Ok(())
}

fn fetch_to_file(
    agent: &ureq::Agent,
    user_agent: &str,
    url: &str,
    dest: &Path,
    max_bytes: u64,
) -> Result<()> {
    let mut resp = agent
        .get(url)
        .header("User-Agent", user_agent)
        .call()
        .with_context(|| format!("GET {url} failed"))?;
    let mut reader = resp.body_mut().as_reader().take(max_bytes + 1);
    let mut file = File::create(dest)
        .with_context(|| format!("failed to create {}", dest.display()))?;
    let written = io::copy(&mut reader, &mut file)
        .with_context(|| format!("failed reading response body from {url}"))?;
    if written > max_bytes {
        bail!("response from {url} exceeded size limit ({max_bytes} bytes)");
    }
    file.flush()?;
    Ok(())
}

fn download_via_gh(
    repo: &str,
    tag: &str,
    dir: &Path,
    archive_name: &str,
    checksum_name: &str,
) -> Result<()> {
    if which_bin("gh").is_none() {
        bail!(
            "could not download release from {repo} (if the repo is private, install `gh` and run `gh auth login`)"
        );
    }
    let auth = Command::new("gh")
        .args(["auth", "status"])
        .output()
        .context("failed to run `gh auth status`")?;
    if !auth.status.success() {
        bail!("gh is not logged in: run `gh auth login`");
    }

    let mut cmd = Command::new("gh");
    cmd.args(["release", "download"]);
    if tag != "latest" {
        cmd.arg(tag);
    }
    cmd.args(["--repo", repo, "--dir"])
        .arg(dir)
        .args(["--pattern", archive_name, "--pattern", checksum_name, "--clobber"]);

    let out = cmd.output().context("failed to run `gh release download`")?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
        bail!("`gh release download` failed: {err}");
    }
    Ok(())
}

fn extract_tar_gz(archive: &Path, dest_dir: &Path) -> Result<()> {
    let out = Command::new("tar")
        .arg("-xzf")
        .arg(archive)
        .arg("-C")
        .arg(dest_dir)
        .output()
        .context("failed to invoke `tar` to extract release archive")?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
        bail!("`tar -xzf` failed: {stderr}");
    }
    Ok(())
}

fn replace_binary_atomically(new_bin: &Path, target_path: &Path) -> Result<()> {
    let parent = target_path.parent().ok_or_else(|| {
        anyhow::anyhow!("target path `{}` has no parent directory", target_path.display())
    })?;
    if !parent.exists() {
        fs::create_dir_all(parent).map_err(|e| map_perm_err(e, parent))?;
    }

    let mut staged = StagedFileGuard::create_in(parent)?;
    {
        let mut src = File::open(new_bin)
            .with_context(|| format!("failed to open extracted binary {}", new_bin.display()))?;
        io::copy(&mut src, staged.file_mut())
            .with_context(|| format!("failed staging binary in {}", parent.display()))?;
        staged.file_mut().flush()?;
    }

    set_executable(staged.path())?;
    clear_macos_quarantine(staged.path());

    fs::rename(staged.path(), target_path).map_err(|e| map_perm_err(e, target_path))?;
    staged.disarm();
    Ok(())
}

fn map_perm_err(err: io::Error, path: &Path) -> anyhow::Error {
    if err.kind() == io::ErrorKind::PermissionDenied {
        anyhow::anyhow!(
            "permission denied writing to {} — re-run with `sudo` or move poulpe to a user-writable directory (e.g. ~/.local/bin)",
            path.display()
        )
    } else {
        anyhow::Error::new(err).context(format!("filesystem error at {}", path.display()))
    }
}

fn set_executable(path: &Path) -> Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o755))
            .with_context(|| format!("failed to chmod 0755 {}", path.display()))?;
    }
    #[cfg(not(unix))]
    {
        let _ = path;
    }
    Ok(())
}

fn clear_macos_quarantine(path: &Path) {
    #[cfg(target_os = "macos")]
    {
        let _ = Command::new("xattr")
            .args(["-d", "com.apple.quarantine"])
            .arg(path)
            .output();
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = path;
    }
}

// --------------------------------------------------------------------------- temp & staging guards

struct TempDirGuard(PathBuf);

impl TempDirGuard {
    fn new(tag: &str) -> Result<Self> {
        let base = std::env::temp_dir();
        let pid = std::process::id();
        for _ in 0..32 {
            let n = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
            let nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0);
            let dir = base.join(format!("poulpe-{tag}-{pid}-{nanos}-{n}"));
            match fs::create_dir(&dir) {
                Ok(()) => {
                    #[cfg(unix)]
                    {
                        use std::os::unix::fs::PermissionsExt;
                        let _ = fs::set_permissions(&dir, fs::Permissions::from_mode(0o700));
                    }
                    return Ok(Self(dir));
                }
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => {
                    return Err(anyhow::Error::new(e)
                        .context(format!("failed to create temp dir {}", dir.display())));
                }
            }
        }
        bail!("failed to allocate unique temporary directory")
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

struct StagedFileGuard {
    path: PathBuf,
    file: Option<File>,
    armed: bool,
}

impl StagedFileGuard {
    fn create_in(dir: &Path) -> Result<Self> {
        let pid = std::process::id();
        for _ in 0..32 {
            let n = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
            let nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0);
            let path = dir.join(format!(".poulpe.upgrade.{pid}.{nanos}.{n}.tmp"));
            match OpenOptions::new().write(true).create_new(true).open(&path) {
                Ok(file) => {
                    return Ok(Self {
                        path,
                        file: Some(file),
                        armed: true,
                    });
                }
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(map_perm_err(e, dir)),
            }
        }
        bail!("failed to allocate staged binary file in {}", dir.display())
    }

    fn path(&self) -> &Path {
        &self.path
    }

    fn file_mut(&mut self) -> &mut File {
        self.file.as_mut().expect("staged file handle open")
    }

    fn disarm(&mut self) {
        self.file = None;
        self.armed = false;
    }
}

impl Drop for StagedFileGuard {
    fn drop(&mut self) {
        self.file = None;
        if self.armed {
            let _ = fs::remove_file(&self.path);
        }
    }
}

// --------------------------------------------------------------------------- pure-Rust SHA-256

/// Compute lowercase hex SHA-256 digest of `data`.
pub fn sha256_bytes(data: &[u8]) -> String {
    let mut h = Sha256::new();
    h.update(data);
    h.finalize_hex()
}

/// Compute lowercase hex SHA-256 digest of the file at `path`.
pub fn sha256_file(path: &Path) -> Result<String> {
    let mut file =
        File::open(path).with_context(|| format!("failed to open {} for hashing", path.display()))?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hasher.finalize_hex())
}

struct Sha256 {
    state: [u32; 8],
    buf: [u8; 64],
    buf_len: usize,
    total_len: u64,
}

impl Sha256 {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];

    fn new() -> Self {
        Self {
            state: [
                0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
                0x5be0cd19,
            ],
            buf: [0u8; 64],
            buf_len: 0,
            total_len: 0,
        }
    }

    fn update(&mut self, mut data: &[u8]) {
        self.total_len = self.total_len.wrapping_add(data.len() as u64);
        if self.buf_len > 0 {
            let take = (64 - self.buf_len).min(data.len());
            self.buf[self.buf_len..self.buf_len + take].copy_from_slice(&data[..take]);
            self.buf_len += take;
            data = &data[take..];
            if self.buf_len == 64 {
                let block = self.buf;
                self.compress(&block);
                self.buf_len = 0;
            }
        }
        while data.len() >= 64 {
            let block: [u8; 64] = data[..64].try_into().unwrap();
            self.compress(&block);
            data = &data[64..];
        }
        if !data.is_empty() {
            self.buf[..data.len()].copy_from_slice(data);
            self.buf_len = data.len();
        }
    }

    fn compress(&mut self, block: &[u8; 64]) {
        let mut w = [0u32; 64];
        for (dst, &chunk) in w.iter_mut().zip(block.as_chunks::<4>().0) {
            *dst = u32::from_be_bytes(chunk);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }

        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = self.state;
        for (&k_i, &w_i) in Self::K.iter().zip(&w) {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = h
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(k_i)
                .wrapping_add(w_i);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);

            h = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }

        self.state[0] = self.state[0].wrapping_add(a);
        self.state[1] = self.state[1].wrapping_add(b);
        self.state[2] = self.state[2].wrapping_add(c);
        self.state[3] = self.state[3].wrapping_add(d);
        self.state[4] = self.state[4].wrapping_add(e);
        self.state[5] = self.state[5].wrapping_add(f);
        self.state[6] = self.state[6].wrapping_add(g);
        self.state[7] = self.state[7].wrapping_add(h);
    }

    fn finalize(mut self) -> [u8; 32] {
        let bit_len = self.total_len.wrapping_mul(8);
        self.buf[self.buf_len] = 0x80;
        self.buf_len += 1;

        if self.buf_len > 56 {
            self.buf[self.buf_len..64].fill(0);
            let block = self.buf;
            self.compress(&block);
            self.buf_len = 0;
        }
        self.buf[self.buf_len..56].fill(0);
        self.buf[56..64].copy_from_slice(&bit_len.to_be_bytes());
        let block = self.buf;
        self.compress(&block);

        let mut out = [0u8; 32];
        for (i, word) in self.state.iter().enumerate() {
            out[i * 4..(i + 1) * 4].copy_from_slice(&word.to_be_bytes());
        }
        out
    }

    fn finalize_hex(self) -> String {
        let digest = self.finalize();
        let mut s = String::with_capacity(64);
        for b in digest {
            use std::fmt::Write as _;
            let _ = write!(&mut s, "{b:02x}");
        }
        s
    }
}
