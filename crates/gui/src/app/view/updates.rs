//! 版本检查、调试版本覆盖、HTTPS 下载、SHA-256 校验、`pkexec` 安装与重启逻辑。

use std::{
    fs,
    io::ErrorKind,
    path::{Path, PathBuf},
    process::Command,
};

use gpui_kit::{App as Gui, prelude::*};
use semver::Version;

use super::{App, desktop::Desktop};
use crate::app::preferences::ActivePreferences;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::app) struct ReleaseAsset {
    pub name: String,
    pub url: String,
    pub install_command: String,
    pub distro: DistroFamily,
    pub checksums_url: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::app) struct ReleaseInfo {
    pub version: String,
    pub notes: String,
    pub html_url: String,
    pub asset: Option<ReleaseAsset>,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(in crate::app) enum DistroFamily {
    Debian,
    Fedora,
    Arch,
}

/// 返回当前用于更新比较与展示的版本号；调试构建下可用 `KTFM_CURRENT_VERSION` 覆盖。
pub(in crate::app) fn current_version() -> String {
    #[cfg(debug_assertions)]
    if let Ok(raw) = std::env::var("KTFM_CURRENT_VERSION") {
        let trimmed = raw.trim().strip_prefix('v').unwrap_or(raw.trim());
        if Version::parse(trimmed).is_ok() {
            return trimmed.to_owned();
        }
    }
    env!("CARGO_PKG_VERSION").to_owned()
}

pub(in crate::app) fn dismiss(cx: &mut Gui) {
    cx.global_mut::<Desktop>().available = None;
}

/// 将指定版本写入配置为已忽略，后续启动检查不再重复提示该版本。
pub(in crate::app) fn ignore_update(version: String, cx: &mut Gui) {
    cx.global_mut::<Desktop>().available = None;
    set_ignored_version(Some(version), cx);
}

/// 清除已忽略的版本号，恢复启动与自动更新弹窗提示。
pub(in crate::app) fn clear_ignored_update(cx: &mut Gui) {
    set_ignored_version(None, cx);
}

fn set_ignored_version(version: Option<String>, cx: &mut Gui) {
    let mut config = cx.global::<ActivePreferences>().0.clone();
    config.general.ignored_update_version.clone_from(&version);
    cx.set_global(ActivePreferences(config));
    cx.background_spawn(async move {
        if let Ok(mut disk) = settings::config::AppConfig::load_from_file() {
            disk.general.ignored_update_version = version;
            if let Err(error) = disk.save_to_file() {
                tracing::warn!(%error, "无法保存忽略的更新版本");
            }
        }
    })
    .detach();
}

fn detect_distro() -> Option<DistroFamily> {
    let content = fs::read_to_string("/etc/os-release").ok()?;
    parse_distro(&content)
}

fn parse_distro(os_release: &str) -> Option<DistroFamily> {
    let lower = os_release.to_ascii_lowercase();
    if lower.contains("arch") || lower.contains("manjaro") || lower.contains("endeavouros") {
        Some(DistroFamily::Arch)
    } else if lower.contains("fedora") || lower.contains("rhel") || lower.contains("centos") {
        Some(DistroFamily::Fedora)
    } else if lower.contains("debian") || lower.contains("ubuntu") || lower.contains("linuxmint") {
        Some(DistroFamily::Debian)
    } else {
        None
    }
}

fn match_asset(
    assets: Option<&[serde_json::Value]>,
    arch: &str,
    distro: Option<DistroFamily>,
) -> Option<ReleaseAsset> {
    let distro = distro?;
    let (suffix, cmd_prefix) = match (distro, arch) {
        (DistroFamily::Debian, "x86_64") => ("_amd64.deb", "sudo apt install ./"),
        (DistroFamily::Debian, "aarch64") => ("_arm64.deb", "sudo apt install ./"),
        (DistroFamily::Fedora, "x86_64") => (".x86_64.rpm", "sudo dnf install ./"),
        (DistroFamily::Fedora, "aarch64") => (".aarch64.rpm", "sudo dnf install ./"),
        (DistroFamily::Arch, "x86_64") => ("-x86_64.pkg.tar.zst", "sudo pacman -U ./"),
        (DistroFamily::Arch, "aarch64") => ("-aarch64.pkg.tar.zst", "sudo pacman -U ./"),
        _ => return None,
    };
    let assets = assets?;
    let item = assets.iter().find(|entry| {
        entry["name"]
            .as_str()
            .is_some_and(|name| name.ends_with(suffix))
    })?;
    let name = item["name"].as_str()?.to_owned();
    if name.contains('/') || name.contains('\\') || name == ".." {
        return None;
    }
    let url = item["browser_download_url"].as_str()?.to_owned();
    let checksums_url = assets
        .iter()
        .find(|entry| entry["name"].as_str() == Some("SHA256SUMS"))
        .and_then(|entry| entry["browser_download_url"].as_str())
        .map(str::to_owned);
    Some(ReleaseAsset {
        install_command: format!("{cmd_prefix}{name}"),
        name,
        url,
        distro,
        checksums_url,
    })
}

/// 临时下载目录守卫，退出作用域时自动清理安装包。
pub(in crate::app) struct TempUpdateDir {
    path: PathBuf,
}

impl TempUpdateDir {
    pub(in crate::app) fn create() -> Result<Self, String> {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let path = std::env::temp_dir().join(format!("ktfm-update-{}-{nanos}", std::process::id()));
        fs::create_dir_all(&path).map_err(|e| tr!("updates.download_failed", error = e))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            // apt 的 _apt 用户需要读取目录和安装包文件。
            let _ = fs::set_permissions(&path, fs::Permissions::from_mode(0o755));
        }
        Ok(Self { path })
    }

    pub(in crate::app) fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempUpdateDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

/// 下载 HTTPS 资源到指定路径。
pub(in crate::app) fn download_file(
    url: &str,
    dest: &Path,
    max_bytes: &str,
    timeout_secs: &str,
) -> Result<(), String> {
    if !url.starts_with("https://") {
        return Err(tr!("updates.invalid_download_url").into());
    }
    let status = Command::new("curl")
        .args([
            "-q",
            "-fsSL",
            "--proto",
            "=https",
            "--tlsv1.2",
            "--max-time",
            timeout_secs,
            "--max-filesize",
            max_bytes,
            "-A",
            concat!("ktfm/", env!("CARGO_PKG_VERSION")),
            "-o",
        ])
        .arg(dest)
        .arg(url)
        .status()
        .map_err(|e| tr!("updates.could_not_start_curl", e = e))?;
    if !status.success() {
        return Err(tr!("updates.download_failed", error = status));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let _ = fs::set_permissions(dest, fs::Permissions::from_mode(0o644));
    }
    Ok(())
}

/// 从 `SHA256SUMS` 内容中提取指定文件名的期望摘要。
fn expected_sha256<'a>(checksums: &'a str, filename: &str) -> Option<&'a str> {
    for line in checksums.lines() {
        let mut parts = line.split_whitespace();
        let (Some(digest), Some(name)) = (parts.next(), parts.next()) else {
            continue;
        };
        let normalized = name.trim_start_matches('*').trim_start_matches("./");
        if normalized == filename && digest.len() == 64 {
            return Some(digest);
        }
    }
    None
}

/// 使用系统 `sha256sum` 校验已下载安装包。
pub(in crate::app) fn verify_sha256(
    package: &Path,
    checksums_path: &Path,
    filename: &str,
) -> Result<(), String> {
    let checksums = fs::read_to_string(checksums_path)
        .map_err(|e| tr!("updates.checksum_failed", error = e))?;
    let expected =
        expected_sha256(&checksums, filename).ok_or_else(|| tr!("updates.checksum_missing"))?;
    let output = Command::new("sha256sum")
        .arg(package)
        .output()
        .map_err(|e| tr!("updates.checksum_failed", error = e))?;
    if !output.status.success() {
        return Err(tr!("updates.checksum_failed", error = output.status));
    }
    let stdout =
        str::from_utf8(&output.stdout).map_err(|e| tr!("updates.checksum_failed", error = e))?;
    let actual = stdout
        .split_whitespace()
        .next()
        .ok_or_else(|| tr!("updates.checksum_failed", error = "empty output"))?;
    if !actual.eq_ignore_ascii_case(expected) {
        return Err(tr!("updates.checksum_mismatch").into());
    }
    Ok(())
}

/// 通过 `pkexec` 调用发行版包管理器安装本地包。
pub(in crate::app) fn install_package(distro: DistroFamily, package: &Path) -> Result<(), String> {
    let mut cmd = Command::new("pkexec");
    match distro {
        DistroFamily::Debian => {
            cmd.args(["apt", "install", "-y"]).arg(package);
        }
        DistroFamily::Fedora => {
            cmd.args(["dnf", "install", "-y"]).arg(package);
        }
        DistroFamily::Arch => {
            cmd.args(["pacman", "-U", "--noconfirm"]).arg(package);
        }
    }
    let output = match cmd.output() {
        Ok(output) => output,
        Err(error) if error.kind() == ErrorKind::NotFound => {
            return Err(tr!("updates.pkexec_missing").into());
        }
        Err(error) => {
            return Err(tr!("updates.install_failed", error = error));
        }
    };
    if output.status.success() {
        return Ok(());
    }
    if matches!(output.status.code(), Some(126 | 127)) {
        return Err(tr!("updates.auth_cancelled").into());
    }
    let stderr = String::from_utf8_lossy(&output.stderr);
    let detail = stderr
        .lines()
        .rev()
        .find(|line| !line.trim().is_empty())
        .map_or_else(|| output.status.to_string(), str::to_owned);
    Err(tr!("updates.install_failed", error = detail))
}

/// 启动新安装的 ktfm 进程。
pub(in crate::app) fn launch_updated_app() -> Result<(), String> {
    let current = std::env::current_exe().map_err(|e| e.to_string())?;
    let candidate = current
        .to_str()
        .and_then(|s| s.strip_suffix(" (deleted)"))
        .map_or_else(|| current.clone(), PathBuf::from);
    let program = if candidate.exists() {
        candidate
    } else {
        PathBuf::from("/usr/bin/ktfm")
    };
    Command::new(program)
        .spawn()
        .map(|_| ())
        .map_err(|e| e.to_string())
}

fn newer(tag: &str) -> Result<Option<String>, String> {
    let version =
        Version::parse(tag.strip_prefix('v').unwrap_or(tag)).map_err(|e| e.to_string())?;
    let current = Version::parse(&current_version()).map_err(|e| e.to_string())?;
    Ok(
        (version.pre.is_empty() && version.cmp_precedence(&current).is_gt())
            .then(|| version.to_string()),
    )
}

fn latest() -> Result<Option<ReleaseInfo>, String> {
    let output = Command::new("curl")
        .args([
            "-q",
            "-sS",
            "--write-out",
            "\n%{http_code}",
            "--max-time",
            "12",
            "--max-filesize",
            "1048576",
            "-A",
            concat!("ktfm/", env!("CARGO_PKG_VERSION")),
            "https://api.github.com/repos/kamiertop/ktfm/releases/latest",
        ])
        .output()
        .map_err(|e| tr!("updates.could_not_start_curl", e = e))?;
    if !output.status.success() {
        return Err(tr!("updates.could_not_fetch_github_releases_check").into());
    }
    parse_release(&output.stdout)
}

fn parse_release(response: &[u8]) -> Result<Option<ReleaseInfo>, String> {
    let (body, status) = str::from_utf8(response)
        .map_err(|err| err.to_string())?
        .rsplit_once('\n')
        .ok_or(tr!("updates.no_release_information_received"))?;
    match status.as_bytes() {
        b"200" => {}
        b"404" => return Err(tr!("updates.no_public_stable_release_found").into()),
        b"403" | b"429" => return Err(tr!("updates.github_rate_limit_reached_try_again").into()),
        _ => return Err(tr!("updates.could_not_fetch_github_releases_try").into()),
    }
    let release: serde_json::Value = serde_json::from_str(body).map_err(|e| e.to_string())?;
    let Some(version) = newer(
        release["tag_name"]
            .as_str()
            .ok_or(tr!("updates.version_number_not_found"))?,
    )?
    else {
        return Ok(None);
    };
    let notes = release["body"]
        .as_str()
        .unwrap_or_default()
        .trim()
        .to_owned();
    let html_url = release["html_url"]
        .as_str()
        .unwrap_or("https://github.com/kamiertop/ktfm/releases/latest")
        .to_owned();
    let asset = match_asset(
        release["assets"].as_array().map(Vec::as_slice),
        std::env::consts::ARCH,
        detect_distro(),
    );
    Ok(Some(ReleaseInfo {
        version,
        notes,
        html_url,
        asset,
    }))
}

/// 启动时的自动检查：若新版本已被用户忽略则静默跳过弹窗。
pub(in crate::app) fn check_updates(cx: &mut Gui) {
    run_check(false, cx);
}

/// 用户在偏好设置中手动点击「检查更新」：即使该版本曾被忽略也弹窗提示。
pub(in crate::app) fn check_updates_manual(cx: &mut Gui) {
    run_check(true, cx);
}

fn run_check(force_prompt: bool, cx: &mut Gui) {
    let desktop = cx.global_mut::<Desktop>();
    if desktop.checking {
        return;
    }
    desktop.checking = true;
    desktop.update = None;
    let work = cx.background_spawn(async { latest() });
    cx.spawn(async move |cx| {
        let result = work.await;
        let prompt = cx.update(|cx| {
            let desktop = cx.global_mut::<Desktop>();
            desktop.checking = false;
            let info = result.as_ref().ok().and_then(Clone::clone);
            desktop.available.clone_from(&info);
            desktop.update = Some(result);
            let ignored = cx
                .global::<ActivePreferences>()
                .0
                .general
                .ignored_update_version
                .as_deref();
            let info =
                info.filter(|item| force_prompt || ignored != Some(item.version.as_str()))?;
            let target = cx
                .active_window()
                .and_then(|window| window.downcast::<App>())
                .or_else(|| {
                    cx.windows()
                        .into_iter()
                        .find_map(|window| window.downcast::<App>())
                });
            target.map(|window| (window, info))
        });
        if let Some((window, info)) = prompt {
            let _ = window.update(cx, |app, window, cx| {
                window.activate_window();
                app.open_update_dialog(info, window, cx);
            });
        }
    })
    .detach();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn release_response_handles_unpublished_and_rate_limited_projects() {
        assert!(parse_release(b"{}\n404").is_err());
        assert!(parse_release(b"{}\n429").is_err());
        assert!(parse_release(b"{}\n200").is_err());
        assert_eq!(
            parse_release(b"{\"tag_name\":\"v999.0.0\",\"body\":\"Hello\"}\n200")
                .unwrap()
                .map(|info| (info.version, info.notes)),
            Some(("999.0.0".into(), "Hello".into()))
        );
    }

    #[test]
    fn parses_release_notes_and_matches_platform_asset() {
        let distro = parse_distro("ID=fedora\nVERSION_ID=43\n");
        assert_eq!(distro, Some(DistroFamily::Fedora));
        let assets = vec![
            serde_json::json!({
                "name": "ktfm_9.9.9-1_amd64.deb",
                "browser_download_url": "https://example.com/deb"
            }),
            serde_json::json!({
                "name": "ktfm-9.9.9-1.x86_64.rpm",
                "browser_download_url": "https://example.com/rpm"
            }),
        ];
        let matched = match_asset(Some(&assets), "x86_64", distro).unwrap();
        assert_eq!(matched.name, "ktfm-9.9.9-1.x86_64.rpm");
        assert_eq!(matched.distro, DistroFamily::Fedora);
        assert_eq!(
            matched.install_command,
            "sudo dnf install ./ktfm-9.9.9-1.x86_64.rpm"
        );
        let sums = "deadbeef  other.rpm\n0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef  ./ktfm-9.9.9-1.x86_64.rpm\n";
        assert_eq!(
            expected_sha256(sums, "ktfm-9.9.9-1.x86_64.rpm"),
            Some("0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef")
        );
    }

    #[test]
    fn rejects_path_traversal_asset_names() {
        let assets = vec![serde_json::json!({
            "name": "../evil.x86_64.rpm",
            "browser_download_url": "https://example.com/evil"
        })];
        assert!(match_asset(Some(&assets), "x86_64", Some(DistroFamily::Fedora)).is_none());
    }

    #[test]
    fn stable_versions_only() {
        assert_eq!(newer(&current_version()).unwrap(), None);
        assert_eq!(newer("v999.0.0-alpha.1").unwrap(), None);
        assert_eq!(newer("v999.0.0").unwrap().as_deref(), Some("999.0.0"));
        assert!(newer("latest").is_err());
    }
}
