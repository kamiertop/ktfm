//! 会话总线和版本检查在同一进程的所有窗口间共享。
use super::{App, WindowTarget};
use crate::app::{browser::PendingSelection, preferences::ActivePreferences, tabs::TabSeed};
use gpui_kit::{App as Gui, Entity, Global, Task, prelude::*};
use semver::Version;
use settings::config::bookmark::Bookmarks;
use std::{collections::HashSet, path::PathBuf, process::Command};
use sys::file_manager::{self, Action, Request};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::app) struct ReleaseAsset {
    pub name: String,
    pub url: String,
    pub install_command: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::app) struct ReleaseInfo {
    pub version: String,
    pub notes: String,
    pub html_url: String,
    pub asset: Option<ReleaseAsset>,
}

pub(in crate::app) struct Desktop {
    bookmarks: Entity<Bookmarks>,
    listener: Option<Task<()>>,
    service: Service,
    update: Option<Result<Option<ReleaseInfo>, String>>,
    pub(in crate::app) checking: bool,
    available: Option<ReleaseInfo>,
}

pub(super) fn install(bookmarks: Entity<Bookmarks>, normal: bool, cx: &mut Gui) {
    cx.set_global(Desktop {
        bookmarks,
        listener: None,
        service: Service::Disabled,
        update: None,
        checking: false,
        available: None,
    });
    let general = &cx.global::<ActivePreferences>().0.general;
    let check = normal && general.check_updates;
    if general.file_manager_service {
        listen(true, cx);
    }
    if check {
        check_updates(cx);
    }
}
impl Global for Desktop {}

enum Service {
    Disabled,
    Connecting,
    Connected,
    Failed(String),
}

impl Desktop {
    pub(in crate::app) fn update_label(&self) -> Option<String> {
        if self.checking {
            return Some(tr!("updates.checking").into());
        }
        self.update.as_ref().map(|result| match result {
            Ok(Some(info)) => tr!("updates.new_version_available", version = info.version),
            Ok(None) => tr!("updates.up_to_date").into(),
            Err(error) => error.clone(),
        })
    }

    pub(in crate::app) fn service_label(&self) -> String {
        match &self.service {
            Service::Disabled => tr!("preferences.uses_d_bus_filemanager1_while_ktfm").into(),
            Service::Connecting => tr!("desktop.connecting_to_session_bus").into(),
            Service::Connected => tr!("desktop.connected_while_ktfm_is_running").into(),
            Service::Failed(error) => tr!(
                "desktop.disconnected_another_file_manager_may_own",
                error = error
            ),
        }
    }
}

pub(in crate::app) fn listen(enabled: bool, cx: &mut Gui) {
    let desktop = cx.global_mut::<Desktop>();
    desktop.listener = None;
    desktop.service = Service::Disabled;
    if !enabled {
        return;
    }
    desktop.service = Service::Connecting;
    let (tx, rx) = async_channel::bounded(16);
    let connect = cx.background_spawn(async move {
        file_manager::register(move |request| tx.try_send(request).is_ok()).await
    });
    let task = cx.spawn(async move |cx| {
        let _connection = match connect.await {
            Ok(connection) => {
                cx.update(|cx| cx.global_mut::<Desktop>().service = Service::Connected);
                connection
            }
            Err(error) => {
                cx.update(|cx| {
                    cx.global_mut::<Desktop>().service = Service::Failed(error.to_string())
                });
                return;
            }
        };
        while let Ok(request) = rx.recv().await {
            let properties = request.action == Action::Properties;
            for (directory, paths) in group(request) {
                let hidden = paths.iter().any(|path| {
                    path.file_name()
                        .is_some_and(|n| n.as_encoded_bytes().starts_with(b"."))
                });
                let item = properties.then(|| paths.first().unwrap_or(&directory).clone());
                let open = cx.update(|cx| {
                    let target = WindowTarget {
                        tab: TabSeed::revealing(directory, hidden),
                        bookmarks: cx.global::<Desktop>().bookmarks.clone(),
                    };
                    App::open_window_at(cx, Some(target))
                });
                let Ok(handle) = open.await else {
                    continue;
                };
                let _ = handle.update(cx, |app, window, cx| {
                    window.activate_window();
                    if !paths.is_empty() {
                        let browser = &mut app.pane_mut().browser;
                        browser.pending_selection = Some(PendingSelection::reveal(
                            browser.selection_revision,
                            paths.into_iter().collect::<HashSet<_>>(),
                        ));
                        browser.restore_snapshot_position();
                    }
                    if let Some(path) = item {
                        let read = cx.background_spawn(async move {
                            vfs::PathEntryReader::default().try_read(path)
                        });
                        cx.spawn_in(window, async move |app, cx| {
                            let entry = read.await;
                            let _ = app.update_in(cx, |app, window, cx| match entry {
                                Ok(entry) => app.open_entry_properties(&entry, window, cx),
                                Err(error) => {
                                    app.workspace_error = Some(error.to_string());
                                    cx.notify();
                                }
                            });
                        })
                        .detach();
                    }
                    cx.notify();
                });
            }
        }
    });
    cx.global_mut::<Desktop>().listener = Some(task);
}

fn group(request: Request) -> Vec<(PathBuf, Vec<PathBuf>)> {
    let mut groups: Vec<(PathBuf, Vec<PathBuf>)> = Vec::new();
    for path in request.paths {
        if request.action == Action::Folders || path.parent().is_none() {
            groups.push((path, vec![]));
        } else if let Some(parent) = path.parent() {
            if request.action == Action::Items
                && let Some((_, paths)) = groups.iter_mut().find(|(dir, _)| dir == parent)
            {
                paths.push(path);
            } else {
                groups.push((parent.to_owned(), vec![path]));
            }
        }
    }
    groups
}

pub(super) fn available_update(cx: &Gui) -> Option<ReleaseInfo> {
    let info = cx.global::<Desktop>().available.clone()?;
    let ignored = cx
        .global::<ActivePreferences>()
        .0
        .general
        .ignored_update_version
        .as_deref();
    (ignored != Some(info.version.as_str())).then_some(info)
}

pub(super) fn dismiss(cx: &mut Gui) {
    cx.global_mut::<Desktop>().available = None;
}

/// 将指定版本写入配置为已忽略，后续启动检查不再重复提示该版本。
pub(in crate::app) fn ignore_update(version: String, cx: &mut Gui) {
    cx.global_mut::<Desktop>().available = None;
    let mut config = cx.global::<ActivePreferences>().0.clone();
    config.general.ignored_update_version = Some(version.clone());
    cx.set_global(ActivePreferences(config));
    cx.background_spawn(async move {
        if let Ok(mut disk) = settings::config::AppConfig::load_from_file() {
            disk.general.ignored_update_version = Some(version);
            if let Err(error) = disk.save_to_file() {
                tracing::warn!(%error, "无法保存忽略的更新版本");
            }
        }
    })
    .detach();
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum DistroFamily {
    Debian,
    Fedora,
    Arch,
}

fn detect_distro() -> Option<DistroFamily> {
    let content = std::fs::read_to_string("/etc/os-release").ok()?;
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
    let (suffix, cmd_prefix) = match (distro?, arch) {
        (DistroFamily::Debian, "x86_64") => ("_amd64.deb", "sudo apt install ./"),
        (DistroFamily::Debian, "aarch64") => ("_arm64.deb", "sudo apt install ./"),
        (DistroFamily::Fedora, "x86_64") => (".x86_64.rpm", "sudo dnf install ./"),
        (DistroFamily::Fedora, "aarch64") => (".aarch64.rpm", "sudo dnf install ./"),
        (DistroFamily::Arch, "x86_64") => ("-x86_64.pkg.tar.zst", "sudo pacman -U ./"),
        (DistroFamily::Arch, "aarch64") => ("-aarch64.pkg.tar.zst", "sudo pacman -U ./"),
        _ => return None,
    };
    let item = assets?.iter().find(|entry| {
        entry["name"]
            .as_str()
            .is_some_and(|name| name.ends_with(suffix))
    })?;
    let name = item["name"].as_str()?.to_owned();
    let url = item["browser_download_url"].as_str()?.to_owned();
    Some(ReleaseAsset {
        install_command: format!("{cmd_prefix}{name}"),
        name,
        url,
    })
}

fn newer(tag: &str) -> Result<Option<String>, String> {
    let version =
        Version::parse(tag.strip_prefix('v').unwrap_or(tag)).map_err(|e| e.to_string())?;
    let current = Version::parse(env!("CARGO_PKG_VERSION")).map_err(|e| e.to_string())?;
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

pub(in crate::app) fn check_updates(cx: &mut Gui) {
    let desktop = cx.global_mut::<Desktop>();
    if desktop.checking {
        return;
    }
    desktop.checking = true;
    desktop.update = None;
    let work = cx.background_spawn(async { latest() });
    cx.spawn(async move |cx| {
        let result = work.await;
        cx.update(|cx| {
            let desktop = cx.global_mut::<Desktop>();
            desktop.checking = false;
            if let Ok(info) = &result {
                desktop.available.clone_from(info);
            }
            desktop.update = Some(result);
        });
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
        assert_eq!(
            matched.install_command,
            "sudo dnf install ./ktfm-9.9.9-1.x86_64.rpm"
        );
    }

    #[test]
    fn stable_versions_only() {
        assert_eq!(newer(env!("CARGO_PKG_VERSION")).unwrap(), None);
        assert_eq!(newer("v999.0.0-alpha.1").unwrap(), None);
        assert_eq!(newer("v999.0.0").unwrap().as_deref(), Some("999.0.0"));
        assert!(newer("latest").is_err());
    }

    #[test]
    fn reveal_groups_siblings_but_properties_keep_each_target() {
        let paths: Vec<PathBuf> = ["/a/1", "/b/2", "/a/3"].map(PathBuf::from).into();
        let groups = group(Request {
            action: Action::Items,
            paths: paths.clone(),
        });
        assert_eq!(groups.len(), 2);
        assert_eq!(groups[0].1, [paths[0].clone(), paths[2].clone()]);
        assert_eq!(
            group(Request {
                action: Action::Properties,
                paths
            })
            .len(),
            3
        );
    }
}
