use poulpe::upgrade::{
    UpgradeOpts, asset_name_for, current_asset_name, download_base_url, normalize_tag,
    parse_sha256_file, resolve_repo, run_upgrade, sha256_bytes, sha256_file,
};
use std::path::{Path, PathBuf};
use std::process::Command;

struct TempDir(PathBuf);
impl TempDir {
    fn new(tag: &str) -> Self {
        let p = std::env::temp_dir().join(format!(
            "poulpe-upgrade-test-{tag}-{}-{}",
            std::process::id(),
            poulpe::workspace::now_ts()
        ));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(&p).unwrap();
        TempDir(p)
    }
}
impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn write_fake_bin(path: &Path, version_output: &str) {
    let script = format!("#!/bin/sh\necho \"{version_output}\"\n");
    std::fs::write(path, script).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
}

fn build_release_dir(release_dir: &Path, archive_name: &str, bin_script: &str) {
    let _ = std::fs::remove_dir_all(release_dir);
    std::fs::create_dir_all(release_dir).unwrap();
    let src_dir = release_dir.join("pkg-src");
    std::fs::create_dir_all(&src_dir).unwrap();
    let bin_path = src_dir.join("poulpe");
    std::fs::write(&bin_path, bin_script).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&bin_path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    let tar_path = release_dir.join(archive_name);
    let out = Command::new("tar")
        .arg("-czf")
        .arg(&tar_path)
        .arg("-C")
        .arg(&src_dir)
        .arg("poulpe")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "tar failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );

    let hash = sha256_file(&tar_path).unwrap();
    let sha_path = release_dir.join(format!("{archive_name}.sha256"));
    std::fs::write(sha_path, format!("{hash}  {archive_name}\n")).unwrap();
    let _ = std::fs::remove_dir_all(&src_dir);
}

#[test]
fn sha256_matches_nist_vectors() {
    assert_eq!(
        sha256_bytes(b""),
        "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
    );
    assert_eq!(
        sha256_bytes(b"abc"),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
    assert_eq!(
        sha256_bytes(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"),
        "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
    );
    let million_a = vec![b'a'; 1_000_000];
    assert_eq!(
        sha256_bytes(&million_a),
        "cdc76e5c9914fb9281a1c7e284d73e67f1809a48a497200e046d39ccc7112cd0"
    );
}

#[test]
fn asset_tag_repo_and_url_helpers() {
    assert_eq!(asset_name_for("macos", "aarch64").unwrap(), "poulpe-darwin-arm64");
    assert_eq!(asset_name_for("macos", "x86_64").unwrap(), "poulpe-darwin-x86_64");
    assert_eq!(asset_name_for("linux", "x86_64").unwrap(), "poulpe-linux-x86_64");
    assert_eq!(asset_name_for("linux", "aarch64").unwrap(), "poulpe-linux-arm64");
    assert!(asset_name_for("windows", "x86_64").is_err());

    assert_eq!(normalize_tag(None), "latest");
    assert_eq!(normalize_tag(Some("")), "latest");
    assert_eq!(normalize_tag(Some("latest")), "latest");
    assert_eq!(normalize_tag(Some("0.2.0")), "v0.2.0");
    assert_eq!(normalize_tag(Some("v0.2.0")), "v0.2.0");

    assert_eq!(
        download_base_url("Sangrene/poulpe", "latest"),
        "https://github.com/Sangrene/poulpe/releases/latest/download"
    );
    assert_eq!(
        download_base_url("Sangrene/poulpe", "v0.2.0"),
        "https://github.com/Sangrene/poulpe/releases/download/v0.2.0"
    );

    assert_eq!(resolve_repo(Some("acme/poulpe")).unwrap(), "acme/poulpe");
    assert!(resolve_repo(Some("bad-repo")).is_err());
    assert!(resolve_repo(Some("a/b/c")).is_err());
    assert!(resolve_repo(Some("owner/bad repo")).is_err());
}

#[test]
fn parse_sha256_handles_standard_and_multiline_formats() {
    let h1 = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
    let h2 = "fedcba9876543210fedcba9876543210fedcba9876543210fedcba9876543210";

    assert_eq!(
        parse_sha256_file(&format!("{h1}  poulpe-darwin-arm64.tar.gz\n"), "poulpe-darwin-arm64.tar.gz")
            .unwrap(),
        h1
    );
    assert_eq!(
        parse_sha256_file(&format!("{h1} *./poulpe-darwin-arm64.tar.gz\n"), "poulpe-darwin-arm64.tar.gz")
            .unwrap(),
        h1
    );
    assert_eq!(
        parse_sha256_file(&format!("{h1}\n"), "poulpe-darwin-arm64.tar.gz").unwrap(),
        h1
    );

    let multi = format!(
        "{h1}  poulpe-linux-x86_64.tar.gz\n{h2}  poulpe-darwin-arm64.tar.gz\n"
    );
    assert_eq!(
        parse_sha256_file(&multi, "poulpe-darwin-arm64.tar.gz").unwrap(),
        h2
    );
    assert!(
        parse_sha256_file("not-a-hash  poulpe-darwin-arm64.tar.gz\n", "poulpe-darwin-arm64.tar.gz")
            .is_err()
    );
}

#[test]
fn end_to_end_check_upgrade_idempotency_and_symlink() {
    let dir = TempDir::new("e2e");
    let bin_dir = dir.0.join("bin");
    let release_dir = dir.0.join("release");
    std::fs::create_dir_all(&bin_dir).unwrap();

    let asset = current_asset_name().unwrap();
    let archive_name = format!("{asset}.tar.gz");

    let real_bin = bin_dir.join("poulpe-real");
    write_fake_bin(&real_bin, "poulpe 0.1.0");
    let link_bin = bin_dir.join("poulpe");
    #[cfg(unix)]
    std::os::unix::fs::symlink(&real_bin, &link_bin).unwrap();
    #[cfg(not(unix))]
    std::fs::copy(&real_bin, &link_bin).unwrap();

    build_release_dir(
        &release_dir,
        &archive_name,
        "#!/bin/sh\necho \"poulpe 0.2.0\"\n",
    );
    let base_url = format!("file://{}", release_dir.display());

    // 1. --check reports update without modifying binary
    let check_out = run_upgrade(&UpgradeOpts {
        check: true,
        target_bin: Some(link_bin.clone()),
        base_url: Some(base_url.clone()),
        ..Default::default()
    })
    .unwrap();
    assert!(
        check_out.iter().any(|l| l.contains("update available") && l.contains("0.2.0")),
        "unexpected check output: {check_out:?}"
    );
    let still_old = Command::new(&real_bin).arg("--version").output().unwrap();
    assert_eq!(String::from_utf8_lossy(&still_old.stdout).trim(), "poulpe 0.1.0");

    // 2. Real upgrade replaces target behind symlink atomically
    let up_out = run_upgrade(&UpgradeOpts {
        target_bin: Some(link_bin.clone()),
        base_url: Some(base_url.clone()),
        ..Default::default()
    })
    .unwrap();
    assert!(
        up_out.iter().any(|l| l.contains("upgraded") && l.contains("0.2.0")),
        "unexpected upgrade output: {up_out:?}"
    );
    #[cfg(unix)]
    assert!(
        std::fs::symlink_metadata(&link_bin).unwrap().file_type().is_symlink(),
        "symlink should remain intact"
    );
    let now_new = Command::new(&link_bin).arg("--version").output().unwrap();
    assert_eq!(String::from_utf8_lossy(&now_new.stdout).trim(), "poulpe 0.2.0");

    // No leftover .tmp staging files in bin directory
    let leftovers: Vec<_> = std::fs::read_dir(&bin_dir)
        .unwrap()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().contains(".poulpe.upgrade."))
        .collect();
    assert!(leftovers.is_empty(), "leftover staging files: {leftovers:?}");

    // 3. Running upgrade again reports already up to date
    let again = run_upgrade(&UpgradeOpts {
        target_bin: Some(link_bin.clone()),
        base_url: Some(base_url.clone()),
        ..Default::default()
    })
    .unwrap();
    assert!(
        again.iter().any(|l| l.contains("already up to date")),
        "expected already up to date: {again:?}"
    );

    // 4. Rolling `latest` rebuild with same version string still detects update via SHA-256
    build_release_dir(
        &release_dir,
        &archive_name,
        "#!/bin/sh\n# rebuilt commit\necho \"poulpe 0.2.0\"\n",
    );
    let rolling_check = run_upgrade(&UpgradeOpts {
        check: true,
        target_bin: Some(link_bin.clone()),
        base_url: Some(base_url.clone()),
        ..Default::default()
    })
    .unwrap();
    assert!(
        rolling_check.iter().any(|l| l.contains("update available") && l.contains("new latest build")),
        "expected rolling build update: {rolling_check:?}"
    );

    let rolling_up = run_upgrade(&UpgradeOpts {
        target_bin: Some(link_bin.clone()),
        base_url: Some(base_url.clone()),
        ..Default::default()
    })
    .unwrap();
    assert!(
        rolling_up.iter().any(|l| l.contains("upgraded poulpe 0.2.0")),
        "expected rolling upgrade output: {rolling_up:?}"
    );

    // 5. --force reinstalls even when hashes match
    let forced = run_upgrade(&UpgradeOpts {
        force: true,
        target_bin: Some(link_bin),
        base_url: Some(base_url),
        ..Default::default()
    })
    .unwrap();
    assert!(
        forced.iter().any(|l| l.contains("upgraded")),
        "expected forced upgrade: {forced:?}"
    );
}

#[test]
fn checksum_mismatch_and_broken_binary_leave_installed_binary_untouched() {
    let dir = TempDir::new("safety");
    let release_dir = dir.0.join("release");
    let asset = current_asset_name().unwrap();
    let archive_name = format!("{asset}.tar.gz");
    let checksum_name = format!("{archive_name}.sha256");

    let target = dir.0.join("poulpe");
    write_fake_bin(&target, "poulpe 0.1.0");
    let orig_sha = sha256_file(&target).unwrap();

    // Case A: bad checksum
    build_release_dir(
        &release_dir,
        &archive_name,
        "#!/bin/sh\necho \"poulpe 0.9.9\"\n",
    );
    std::fs::write(
        release_dir.join(&checksum_name),
        format!("0000000000000000000000000000000000000000000000000000000000000000  {archive_name}\n"),
    )
    .unwrap();

    let err = run_upgrade(&UpgradeOpts {
        target_bin: Some(target.clone()),
        base_url: Some(format!("file://{}", release_dir.display())),
        ..Default::default()
    })
    .unwrap_err();
    assert!(
        format!("{err:#}").contains("checksum mismatch"),
        "unexpected error: {err:#}"
    );
    assert_eq!(sha256_file(&target).unwrap(), orig_sha);

    // Case B: valid checksum, but downloaded binary fails `--version`
    build_release_dir(
        &release_dir,
        &archive_name,
        "#!/bin/sh\necho 'boom' >&2\nexit 1\n",
    );

    let err2 = run_upgrade(&UpgradeOpts {
        target_bin: Some(target.clone()),
        base_url: Some(format!("file://{}", release_dir.display())),
        ..Default::default()
    })
    .unwrap_err();
    assert!(
        format!("{err2:#}").contains("--version"),
        "unexpected error: {err2:#}"
    );
    assert_eq!(sha256_file(&target).unwrap(), orig_sha);
}
