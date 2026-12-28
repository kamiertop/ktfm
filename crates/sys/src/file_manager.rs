//! 当前用户的目录关联与会话总线文件管理器接口。
mod activation;
pub use activation::{ACTIVATION_ARG, reload_services, set_activation};
use futures_lite::StreamExt as _;
use gio::prelude::*;
use std::{io, path::PathBuf};
use url::Url;
use zbus::{Connection, connection::Builder, fdo};

const DIRECTORY: &str = "inode/directory";
const NAME: &str = "org.freedesktop.FileManager1";
const PATH: &str = "/org/freedesktop/FileManager1";

pub fn directory_handler(id: &str, set: bool) -> io::Result<(Option<String>, bool)> {
    if set {
        let app = gio::AppInfo::all_for_type(DIRECTORY)
            .into_iter()
            .find(|app| app.id().as_deref() == Some(id))
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "请先安装 ktfm 桌面入口"))?;
        app.set_as_default_for_type(DIRECTORY)
            .map_err(io::Error::other)?;
    }
    let current = gio::AppInfo::default_for_type(DIRECTORY, false);
    let active = current.as_ref().and_then(AppInfoExt::id).as_deref() == Some(id);
    if set && !active {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "桌面环境未应用目录关联",
        ));
    }
    Ok((current.map(|app| app.display_name().to_string()), active))
}

#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum Action {
    Folders,
    Items,
    Properties,
}

#[derive(Debug)]
pub struct Request {
    pub action: Action,
    pub paths: Vec<PathBuf>,
}

struct Service(Box<dyn Fn(Request) -> bool + Send + Sync>);

impl Service {
    fn dispatch(&self, action: Action, uris: &[String]) -> fdo::Result<()> {
        if uris.is_empty() || uris.len() > 128 {
            return Err(fdo::Error::InvalidArgs("请提供 1 至 128 个本地 URI".into()));
        }
        let paths = uris
            .iter()
            .map(|uri| {
                Url::parse(uri)
                    .ok()
                    .filter(|url| {
                        url.scheme() == "file" && url.query().is_none() && url.fragment().is_none()
                    })
                    .and_then(|url| url.to_file_path().ok())
                    .filter(|path| {
                        path.is_absolute() && !path.as_os_str().as_encoded_bytes().contains(&0)
                    })
                    .ok_or_else(|| fdo::Error::InvalidArgs("仅支持本地 file URI".into()))
            })
            .collect::<fdo::Result<Vec<_>>>()?;
        if !(self.0)(Request { action, paths }) {
            return Err(fdo::Error::Failed("文件管理器忙，请稍后重试".into()));
        }
        Ok(())
    }
}

#[zbus::interface(name = "org.freedesktop.FileManager1")]
impl Service {
    fn show_folders(&self, uris: Vec<String>, startup_id: &str) -> fdo::Result<()> {
        let _ = startup_id;
        self.dispatch(Action::Folders, &uris)
    }
    fn show_items(&self, uris: Vec<String>, startup_id: &str) -> fdo::Result<()> {
        let _ = startup_id;
        self.dispatch(Action::Items, &uris)
    }
    fn show_item_properties(&self, uris: Vec<String>, startup_id: &str) -> fdo::Result<()> {
        let _ = startup_id;
        self.dispatch(Action::Properties, &uris)
    }
}

pub struct Registration {
    connection: Connection,
    acquired: Option<fdo::NameAcquiredStream>,
}

impl Registration {
    pub fn is_queued(&self) -> bool {
        self.acquired.is_some()
    }

    pub async fn wait_for_ownership(mut self) -> zbus::Result<Connection> {
        if let Some(stream) = &mut self.acquired {
            stream
                .next()
                .await
                .ok_or_else(|| zbus::Error::Failure("等待文件管理器服务时会话总线已断开".into()))?;
        }
        Ok(self.connection)
    }
}

pub async fn register(
    send: impl Fn(Request) -> bool + Send + Sync + 'static,
) -> zbus::Result<Registration> {
    let connection = Builder::session()
        .serve_at(PATH, Service(Box::new(send)))
        .build()
        .await?;
    // 先订阅再申请，避免原持有者恰好退出时错过接管通知。
    let acquired = fdo::DBusProxy::new(&connection)
        .await?
        .receive_name_acquired_with_args(&[(0, NAME)])
        .await?;
    // 仅在对方允许替换时立即接管，否则由总线排队，关闭开关会一并释放连接。
    let reply = connection
        .request_name_with_flags(NAME, fdo::RequestNameFlags::REPLACE_EXISTING)
        .await?;
    Ok(Registration {
        connection,
        acquired: (reply == fdo::RequestNameReply::InQueue).then_some(acquired),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    #[test]
    fn directory_association_is_opt_in() -> io::Result<()> {
        use std::{env, fs, process::Command};
        const ID: &str = "io.github.kamiertop.ktfm.Test.desktop";
        const CHILD: &str = "KTFM_ASSOCIATION_TEST_DIR";
        if let Some(root) = env::var_os(CHILD) {
            assert_eq!(env::var_os("XDG_CONFIG_HOME"), Some(root));
            assert!(!directory_handler(ID, false)?.1);
            assert!(directory_handler(ID, true)?.1);
            assert!(directory_handler(ID, false)?.1);
            return Ok(());
        }
        // 仅在临时 XDG 目录中修改关联，隔离 GIO 的进程级缓存。
        let tmp = tempfile::tempdir()?;
        let apps = tmp.path().join("applications");
        fs::create_dir(&apps)?;
        fs::write(
            apps.join(ID),
            "[Desktop Entry]\nType=Application\nName=ktfm test\nExec=/bin/true %F\nMimeType=inode/directory;\n",
        )?;
        fs::write(
            apps.join("mimeinfo.cache"),
            format!("[MIME Cache]\ninode/directory={ID};\n"),
        )?;
        fs::write(
            tmp.path().join("mimeapps.list"),
            "[Default Applications]\ninode/directory=other.desktop;\n",
        )?;
        fs::write(
            apps.join("other.desktop"),
            "[Desktop Entry]\nType=Application\nName=Other\nExec=/bin/true %F\nMimeType=inode/directory;\n",
        )?;
        let result = Command::new(env::current_exe()?)
            .args([
                "--exact",
                "file_manager::tests::directory_association_is_opt_in",
            ])
            .env(CHILD, tmp.path())
            .env("XDG_CONFIG_HOME", tmp.path())
            .env("XDG_DATA_HOME", tmp.path())
            .env_remove("XDG_CURRENT_DESKTOP")
            .output()?;
        assert!(
            result.status.success(),
            "{}{}",
            String::from_utf8_lossy(&result.stdout),
            String::from_utf8_lossy(&result.stderr)
        );
        Ok(())
    }

    #[test]
    fn local_uri_validation() {
        let (tx, rx) = mpsc::channel();
        let service = Service(Box::new(move |request| tx.send(request).is_ok()));
        for uri in [
            "https://example.org",
            "file://server/path",
            "file:///a%00b",
            "/tmp",
        ] {
            assert!(service.dispatch(Action::Items, &[uri.into()]).is_err());
        }
        service
            .dispatch(Action::Items, &["file:///tmp/a%20b".into()])
            .unwrap();
        assert_eq!(rx.try_recv().unwrap().paths, [PathBuf::from("/tmp/a b")]);
    }

    #[test]
    #[ignore = "仅在 dbus-run-session 隔离会话中运行"]
    fn session_round_trip() {
        futures_lite::future::block_on(async {
            let previous = Connection::session().await.unwrap();
            previous
                .request_name_with_flags(NAME, fdo::RequestNameFlags::DO_NOT_QUEUE)
                .await
                .unwrap();
            let (tx, rx) = mpsc::channel();
            let service = register(move |request| tx.send(request).is_ok())
                .await
                .unwrap();
            assert!(service.is_queued());
            previous.release_name(NAME).await.unwrap();
            let service = service.wait_for_ownership().await.unwrap();
            let client = Connection::session().await.unwrap();
            for (method, action) in [
                ("ShowFolders", Action::Folders),
                ("ShowItems", Action::Items),
                ("ShowItemProperties", Action::Properties),
            ] {
                client
                    .call_method(
                        Some(NAME),
                        PATH,
                        Some(NAME),
                        method,
                        &(vec!["file:///tmp"], ""),
                    )
                    .await
                    .unwrap();
                assert_eq!(rx.try_recv().unwrap().action, action);
            }
            service.release_name(NAME).await.unwrap();
            previous
                .request_name_with_flags(NAME, fdo::RequestNameFlags::ALLOW_REPLACEMENT)
                .await
                .unwrap();
            let replacement = register(|_| true).await.unwrap();
            assert!(!replacement.is_queued());
        });
    }
}
