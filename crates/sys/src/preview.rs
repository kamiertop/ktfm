//! 通过会话 D-Bus 调用 GNOME Sushi 快速预览。

use std::io;
use std::path::Path;

use gio::glib::{Variant, variant::ToVariant as _};
use gio::prelude::FileExt as _;
use gio::{BusType, Cancellable, DBusCallFlags, DBusError};

/// 显示指定项目的预览。再次预览同一项目时，由 Sushi 关闭窗口。
///
/// # Errors
///
/// 项目无法读取，或会话总线无法调用 Sushi 时返回错误。
pub fn show(path: &Path, parent: &str) -> io::Result<()> {
    let metadata = path.metadata()?;
    if !metadata.is_file() && !metadata.is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "此项目类型无法预览",
        ));
    }
    let uri = gio::File::for_path(path).uri();
    let bus = gio::bus_get_sync(BusType::Session, Cancellable::NONE).map_err(io::Error::other)?;
    let call = |parameters: &Variant| {
        bus.call_sync(
            Some("org.gnome.NautilusPreviewer"),
            "/org/gnome/NautilusPreviewer",
            "org.gnome.NautilusPreviewer2",
            "ShowFile",
            Some(parameters),
            None,
            DBusCallFlags::NONE,
            5_000,
            Cancellable::NONE,
        )
    };
    let result = call(&(uri.as_str(), parent, true, "").to_variant());
    let result = match result {
        // 旧版同一接口没有激活令牌参数。
        Err(error) if error.matches(DBusError::InvalidArgs) => {
            call(&(uri.as_str(), parent, true).to_variant())
        }
        result => result,
    };
    result.map(|_| ()).map_err(|error| {
        if error.matches(DBusError::ServiceUnknown) || error.matches(DBusError::NameHasNoOwner) {
            io::Error::new(io::ErrorKind::NotFound, "未找到 GNOME Sushi 快速预览服务")
        } else {
            io::Error::other(error)
        }
    })
}
