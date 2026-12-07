use std::fs::{self, File};
use std::io::{self, IsTerminal, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail, ensure};
use semver::Version;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

const API: &str = "https://api.github.com/repos/son261103/novel_cli/releases/latest";
const DOWNLOAD_BASE: &str = "https://github.com/son261103/novel_cli/releases/download";
const VERSION: &str = env!("CARGO_PKG_VERSION");
const DAY: u64 = 24 * 60 * 60;
const MAX_DOWNLOAD: u64 = 100 * 1024 * 1024;

#[derive(Debug, Deserialize)]
struct Release {
    tag_name: String,
    draft: bool,
    prerelease: bool,
    assets: Vec<Asset>,
}

#[derive(Debug, Deserialize)]
struct Asset {
    name: String,
    browser_download_url: String,
}

#[derive(Default, Deserialize, Serialize)]
struct CheckCache {
    checked_at: u64,
    latest_version: Option<String>,
}

fn platform_asset() -> Result<&'static str> {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("windows", "x86_64") => Ok("novel.exe"),
        ("linux", "x86_64") => Ok("novel-linux-x86_64.tar.gz"),
        _ => bail!("Chưa có bản tự cập nhật cho hệ điều hành/CPU này."),
    }
}

impl Release {
    fn version(&self) -> Result<Version> {
        ensure!(
            !self.draft && !self.prerelease,
            "Release chưa phải bản ổn định."
        );
        let version = Version::parse(
            self.tag_name
                .strip_prefix('v')
                .context("Tag thiếu tiền tố v")?,
        )?;
        ensure!(version.pre.is_empty(), "Bỏ qua phiên bản thử nghiệm.");
        Ok(version)
    }

    fn asset_url(&self, name: &str) -> Result<&str> {
        let expected = format!("{DOWNLOAD_BASE}/{}/{name}", self.tag_name);
        let asset = self
            .assets
            .iter()
            .find(|a| a.name == name)
            .with_context(|| format!("Release thiếu file {name}; hãy thử lại sau."))?;
        ensure!(
            asset.browser_download_url == expected,
            "Đường dẫn tải {name} không thuộc Release chính thức."
        );
        Ok(&asset.browser_download_url)
    }
}

fn agent(timeout: Duration) -> ureq::Agent {
    ureq::Agent::new_with_config(
        ureq::Agent::config_builder()
            .timeout_connect(Some(Duration::from_secs(5)))
            .timeout_global(Some(timeout))
            .build(),
    )
}

fn fetch_release(url: &str, timeout: Duration) -> Result<Release> {
    let mut response = agent(timeout)
        .get(url)
        .header("User-Agent", concat!("novel/", env!("CARGO_PKG_VERSION")))
        .header("Accept", "application/vnd.github+json")
        .call()
        .context("Không kiểm tra được GitHub Releases; hãy kiểm tra kết nối và thử lại sau.")?;
    let mut bytes = Vec::new();
    response
        .body_mut()
        .as_reader()
        .take(1024 * 1024 + 1)
        .read_to_end(&mut bytes)?;
    ensure!(bytes.len() <= 1024 * 1024, "Thông tin Release quá lớn.");
    let release: Release = serde_json::from_slice(&bytes)?;
    release.version()?;
    Ok(release)
}

fn is_newer(latest: &str, current: &str) -> bool {
    match (Version::parse(latest), Version::parse(current)) {
        (Ok(latest), Ok(current)) => latest.pre.is_empty() && latest > current,
        _ => false,
    }
}

fn cache_path() -> Option<PathBuf> {
    Some(
        dirs::cache_dir()?
            .join("novel_cli")
            .join("update-check.json"),
    )
}

fn write_cache(path: &Path, cache: &CheckCache) -> Result<()> {
    let parent = path.parent().context("Thư mục cache không hợp lệ")?;
    fs::create_dir_all(parent)?;
    let mut file = tempfile::NamedTempFile::new_in(parent)?;
    serde_json::to_writer(file.as_file_mut(), cache)?;
    file.persist(path)?;
    Ok(())
}

fn check_due(checked_at: u64, now: u64) -> bool {
    checked_at == 0 || now < checked_at || now - checked_at >= DAY
}

/// Called on a worker thread. Offline/rate-limit failures never interrupt reading.
pub fn background_notice() -> Option<String> {
    let asset = platform_asset().ok()?;
    let path = cache_path()?;
    let now = SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_secs();
    cached_notice(&path, asset, now, || {
        fetch_release(API, Duration::from_secs(8))
    })
}

fn cached_notice(
    path: &Path,
    asset: &str,
    now: u64,
    fetch: impl FnOnce() -> Result<Release>,
) -> Option<String> {
    let mut cache: CheckCache = fs::read(path)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default();
    if check_due(cache.checked_at, now) {
        if let Ok(release) = fetch() {
            // Only advertise a release when both the build and its checksum are available.
            if release.asset_url(asset).is_ok() && release.asset_url("SHA256SUMS").is_ok() {
                cache.latest_version = release.version().ok().map(|v| v.to_string());
            }
        }
        cache.checked_at = now;
        let _ = write_cache(path, &cache);
    }
    let latest = cache.latest_version?;
    is_newer(&latest, VERSION)
        .then(|| format!("Có v{latest} (đang dùng v{VERSION}) · Thoát rồi chạy: novel update"))
}

fn download(url: &str, destination: &Path, limit: u64) -> Result<()> {
    let mut response = agent(Duration::from_secs(120))
        .get(url)
        .header("User-Agent", concat!("novel/", env!("CARGO_PKG_VERSION")))
        .call()
        .with_context(|| format!("Không tải được {url}"))?;
    let mut file = File::create(destination)?;
    let count = io::copy(
        &mut response.body_mut().as_reader().take(limit + 1),
        &mut file,
    )?;
    ensure!(count <= limit, "File tải về vượt giới hạn kích thước.");
    file.sync_all()?;
    Ok(())
}

fn expected_checksum(manifest: &str, name: &str) -> Result<String> {
    let mut found = None;
    for line in manifest.lines() {
        let mut fields = line.split_whitespace();
        if let (Some(hash), Some(file)) = (fields.next(), fields.next()) {
            if file.trim_start_matches('*') == name {
                ensure!(found.is_none(), "Checksum bị trùng cho {name}.");
                ensure!(
                    fields.next().is_none()
                        && hash.len() == 64
                        && hash.bytes().all(|b| b.is_ascii_hexdigit()),
                    "Checksum của {name} không hợp lệ."
                );
                found = Some(hash.to_ascii_lowercase());
            }
        }
    }
    found.with_context(|| format!("Không tìm thấy checksum của {name}."))
}

fn verify_checksum(file: &Path, expected: &str) -> Result<()> {
    let mut hasher = Sha256::new();
    let mut reader = File::open(file)?;
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = reader.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    ensure!(
        format!("{:x}", hasher.finalize()) == expected,
        "Checksum không khớp. Giữ nguyên bản đang dùng; hãy thử tải lại."
    );
    Ok(())
}

fn extract_linux(archive: &Path, destination: &Path) -> Result<()> {
    let decoder = flate2::read::GzDecoder::new(File::open(archive)?);
    let mut archive = tar::Archive::new(decoder);
    let mut found = false;
    for entry in archive.entries()? {
        let mut entry = entry?;
        if entry.path()?.as_ref() != Path::new("novel") {
            continue;
        }
        ensure!(
            !found && entry.header().entry_type().is_file(),
            "File novel trong gói cập nhật không hợp lệ."
        );
        ensure!(
            entry.size() <= MAX_DOWNLOAD,
            "File novel trong gói cập nhật quá lớn."
        );
        let mut output = File::create(destination)?;
        io::copy(&mut entry, &mut output)?;
        output.sync_all()?;
        found = true;
    }
    ensure!(found, "Gói cập nhật không chứa file novel.");
    Ok(())
}

fn verify_executable(path: &Path, expected_version: &str) -> Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o755))?;
    }
    let mut child = Command::new(path)
        .arg("--version")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .context("Bản mới không chạy được; giữ nguyên bản đang dùng.")?;
    let started = Instant::now();
    loop {
        if let Some(status) = child.try_wait()? {
            let mut output = String::new();
            child
                .stdout
                .take()
                .context("Thiếu stdout")?
                .take(4096)
                .read_to_string(&mut output)?;
            ensure!(
                status.success() && output.trim() == format!("novel {expected_version}"),
                "Phiên bản của file tải về không đúng; giữ nguyên bản đang dùng."
            );
            return Ok(());
        }
        if started.elapsed() > Duration::from_secs(10) {
            let _ = child.kill();
            let _ = child.wait();
            bail!("Bản mới không phản hồi; giữ nguyên bản đang dùng.");
        }
        std::thread::sleep(Duration::from_millis(25));
    }
}

pub fn run(check_only: bool, yes: bool) -> Result<()> {
    let asset = platform_asset()?;
    println!("Đang dùng novel v{VERSION}. Đang kiểm tra phiên bản mới...");
    let release = fetch_release(API, Duration::from_secs(15))?;
    let latest = release.version()?.to_string();
    if !is_newer(&latest, VERSION) {
        println!("Bạn đang dùng bản mới nhất (v{VERSION}).");
        return Ok(());
    }
    let asset_url = release.asset_url(asset)?;
    let checksum_url = release.asset_url("SHA256SUMS")?;
    let installed = std::env::current_exe()?;
    println!(
        "Có phiên bản v{latest}. File hiện tại: {}",
        installed.display()
    );
    if check_only {
        println!("Chạy novel update để cập nhật, hoặc tải bộ cài từ GitHub Releases.");
        return Ok(());
    }
    if !yes {
        ensure!(
            io::stdin().is_terminal(),
            "Thêm --yes để cập nhật khi chạy không tương tác."
        );
        print!("Cập nhật lên v{latest}? [y/N] ");
        io::stdout().flush()?;
        let mut answer = String::new();
        io::stdin().read_line(&mut answer)?;
        if !matches!(answer.trim().to_ascii_lowercase().as_str(), "y" | "yes") {
            println!("Đã hủy cập nhật.");
            return Ok(());
        }
    }
    let staging = tempfile::tempdir()?;
    let manifest = staging.path().join("SHA256SUMS");
    download(checksum_url, &manifest, 1024 * 1024)?;
    let expected = expected_checksum(&fs::read_to_string(manifest)?, asset)?;
    let archive = staging.path().join(asset);
    println!("Đang tải v{latest}...");
    download(asset_url, &archive, MAX_DOWNLOAD)?;
    verify_checksum(&archive, &expected)?;
    let executable = if asset.ends_with(".tar.gz") {
        let path = staging.path().join("novel");
        extract_linux(&archive, &path)?;
        path
    } else {
        archive
    };
    verify_executable(&executable, &latest)?;
    self_replace::self_replace(&executable)
        .context("Không thay được chương trình. Hãy đóng các cửa sổ Novel khác và kiểm tra quyền ghi, hoặc tải bản mới và cài lại.")?;
    println!(
        "Đã cập nhật lên v{latest}. Mở lại bằng lệnh novel hoặc nhấp đúp file để dùng bản mới."
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn background_check_reuses_cache_and_tolerates_offline_failures() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("cache.json");
        let release = serde_json::from_value(serde_json::json!({
            "tag_name": "v9.0.0", "draft": false, "prerelease": false,
            "assets": [
                { "name": "novel.exe", "browser_download_url": format!("{DOWNLOAD_BASE}/v9.0.0/novel.exe") },
                { "name": "SHA256SUMS", "browser_download_url": format!("{DOWNLOAD_BASE}/v9.0.0/SHA256SUMS") }
            ]
        })).unwrap();
        assert!(
            cached_notice(&path, "novel.exe", 100, || Ok(release))
                .unwrap()
                .contains("v9.0.0")
        );
        assert!(
            cached_notice(&path, "novel.exe", 101, || panic!("must use daily cache")).is_some()
        );
        assert!(cached_notice(&path, "novel.exe", 100 + DAY, || bail!("offline")).is_some());
        assert!(
            cached_notice(&path, "novel.exe", 101 + DAY, || panic!(
                "must cache failed attempt"
            ))
            .is_some()
        );
        let empty = temp.path().join("empty-cache.json");
        assert!(cached_notice(&empty, "novel.exe", 100, || bail!("offline")).is_none());
    }

    #[test]
    fn compares_semantic_versions_without_downgrading() {
        assert!(is_newer("0.1.10", "0.1.9"));
        assert!(!is_newer("0.1.1", "0.1.1"));
        assert!(!is_newer("0.1.0", "0.1.1"));
        assert!(!is_newer("0.2.0-beta.1", "0.1.1"));
        assert!(!is_newer("invalid", "0.1.1"));
    }

    #[test]
    fn caches_checks_for_a_day_and_recovers_from_clock_changes() {
        assert!(check_due(0, 10));
        assert!(!check_due(100, 101));
        assert!(!check_due(100, DAY + 99));
        assert!(check_due(100, DAY + 100));
        assert!(check_due(100, 99));
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("cache.json");
        for version in ["0.1.2", "0.1.3"] {
            write_cache(
                &path,
                &CheckCache {
                    checked_at: 100,
                    latest_version: Some(version.into()),
                },
            )
            .unwrap();
            let cache: CheckCache = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
            assert_eq!(cache.latest_version.as_deref(), Some(version));
        }
    }

    #[test]
    fn requires_stable_release_and_official_asset_urls() {
        let mut release: Release = serde_json::from_value(serde_json::json!({
            "tag_name": "v0.1.2", "draft": false, "prerelease": false,
            "assets": [{ "name": "novel.exe", "browser_download_url": format!("{DOWNLOAD_BASE}/v0.1.2/novel.exe") }]
        })).unwrap();
        assert_eq!(release.version().unwrap().to_string(), "0.1.2");
        assert!(release.asset_url("novel.exe").is_ok());
        assert!(release.asset_url("SHA256SUMS").is_err());
        release.assets[0].browser_download_url = "https://example.com/novel.exe".into();
        assert!(release.asset_url("novel.exe").is_err());
        release.prerelease = true;
        assert!(release.version().is_err());
        release.prerelease = false;
        release.draft = true;
        assert!(release.version().is_err());
    }

    #[test]
    fn checksum_failure_preserves_the_download_and_rejects_bad_manifests() {
        let temp = tempfile::tempdir().unwrap();
        let file = temp.path().join("novel.exe");
        fs::write(&file, b"new executable").unwrap();
        let hash = format!("{:x}", Sha256::digest(b"new executable"));
        let manifest = format!("{}  novel.exe\n", hash.to_uppercase());
        assert_eq!(expected_checksum(&manifest, "novel.exe").unwrap(), hash);
        verify_checksum(&file, &hash).unwrap();
        fs::write(&file, b"corrupt download").unwrap();
        assert!(verify_checksum(&file, &hash).is_err());
        assert!(expected_checksum(&manifest.repeat(2), "novel.exe").is_err());
        assert!(expected_checksum("bad  novel.exe", "novel.exe").is_err());
        assert!(expected_checksum(&manifest, "novel-linux-x86_64.tar.gz").is_err());
    }

    #[test]
    fn extracts_only_the_expected_regular_executable() {
        let temp = tempfile::tempdir().unwrap();
        let archive = temp.path().join("release.tar.gz");
        let encoder = flate2::write::GzEncoder::new(
            File::create(&archive).unwrap(),
            flate2::Compression::default(),
        );
        let mut builder = tar::Builder::new(encoder);
        for (name, bytes) in [
            ("README.md", b"ignore".as_slice()),
            ("nested/novel", b"ignore"),
            ("novel", b"executable"),
        ] {
            let mut header = tar::Header::new_gnu();
            header.set_size(bytes.len() as u64);
            header.set_mode(0o755);
            header.set_cksum();
            builder.append_data(&mut header, name, bytes).unwrap();
        }
        builder.into_inner().unwrap().finish().unwrap();
        let dest = temp.path().join("output");
        extract_linux(&archive, &dest).unwrap();
        assert_eq!(fs::read(dest).unwrap(), b"executable");
        assert!(!temp.path().join("README.md").exists());
        assert!(!temp.path().join("nested").exists());
    }

    #[test]
    fn verifies_downloaded_executable_before_replacing() {
        let temp = tempfile::tempdir().unwrap();
        let invalid = temp.path().join("invalid.exe");
        fs::write(&invalid, "not an executable").unwrap();
        assert!(verify_executable(&invalid, "0.1.2").is_err());
    }

    #[test]
    fn fetches_release_and_download_with_real_http() {
        use std::net::TcpListener;
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            for body in [
                br#"{"tag_name":"v0.1.2","draft":false,"prerelease":false,"assets":[]}"#.as_slice(),
                b"payload",
                b"too large",
            ] {
                let (mut stream, _) = listener.accept().unwrap();
                let mut request = [0; 4096];
                stream.read(&mut request).unwrap();
                write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                )
                .unwrap();
                stream.write_all(body).unwrap();
            }
        });
        assert_eq!(
            fetch_release(&base, Duration::from_secs(2))
                .unwrap()
                .version()
                .unwrap()
                .to_string(),
            "0.1.2"
        );
        let temp = tempfile::tempdir().unwrap();
        let file = temp.path().join("download");
        download(&base, &file, 10).unwrap();
        assert_eq!(fs::read(&file).unwrap(), b"payload");
        assert!(download(&base, &file, 3).is_err());
        server.join().unwrap();
    }

    #[test]
    fn replaces_running_copy() {
        const CHILD: &str = "NOVEL_REPLACE_TEST_PAYLOAD";
        if let Some(payload) = std::env::var_os(CHILD) {
            self_replace::self_replace(payload).unwrap();
            return;
        }
        let temp = tempfile::tempdir().unwrap();
        let current = std::env::current_exe().unwrap();
        let running = temp.path().join("running.exe");
        let payload = temp.path().join("payload.exe");
        fs::copy(&current, &running).unwrap();
        fs::copy(&current, &payload).unwrap();
        let marker = b"novel self-replacement verified";
        fs::OpenOptions::new()
            .append(true)
            .open(&payload)
            .unwrap()
            .write_all(marker)
            .unwrap();
        let status = Command::new(&running)
            .args([
                "--exact",
                "update::tests::replaces_running_copy",
                "--nocapture",
            ])
            .env(CHILD, &payload)
            .status()
            .unwrap();
        assert!(status.success());
        assert!(fs::read(&running).unwrap().ends_with(marker));
        assert!(
            Command::new(&running)
                .arg("--list")
                .stdout(Stdio::null())
                .status()
                .unwrap()
                .success()
        );
    }
}
