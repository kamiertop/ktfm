//! 只修改当前用户的文件选择器首选项，保留其他 Portal 的配置和注释。
use super::{AppConfig, Error, Result};
use directories::BaseDirs;
use std::{
    env, fs, io,
    path::{Path, PathBuf},
};

const KEY: &str = "org.freedesktop.impl.portal.FileChooser";
const MARK: &str = "# ktfm: previous FileChooser = ";
const CREATED: &str = "# ktfm: inherited portal preferences = ";

pub struct Change {
    path: PathBuf,
    before: Option<String>,
    after: Option<String>,
}

fn read(path: &Path) -> io::Result<Option<String>> {
    match fs::symlink_metadata(path) {
        Ok(m) if m.is_file() => fs::read_to_string(path).map(Some),
        Ok(_) => Err(io::Error::other(format!(
            "不是普通配置文件：{}",
            path.display()
        ))),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

impl Change {
    fn apply(&self) -> Result<()> {
        if read(&self.path)? != self.before {
            return Err(io::Error::other("Portal 配置已被其他程序修改").into());
        }
        if let Some(data) = &self.after {
            AppConfig::atomic_write(&self.path, data)
        } else {
            fs::remove_file(&self.path)?;
            Ok(())
        }
    }

    pub fn rollback(mut self) -> Result<()> {
        std::mem::swap(&mut self.before, &mut self.after);
        self.apply()
    }
}

fn edit(text: &str, enabled: bool) -> io::Result<String> {
    let mut lines: Vec<_> = text.split_inclusive('\n').map(str::to_owned).collect();
    let Some(start) = lines.iter().position(|s| s.trim() == "[preferred]") else {
        return Err(io::Error::other("Portal 配置缺少 [preferred]"));
    };
    let mut keys = lines
        .iter()
        .enumerate()
        .skip(start + 1)
        .take_while(|(_, s)| !s.trim_start().starts_with('['))
        .filter(|(_, s)| s.split_once('=').is_some_and(|(key, _)| key.trim() == KEY))
        .map(|(i, _)| i);
    let key = keys.next();
    if keys.next().is_some() {
        return Err(io::Error::other("Portal 配置包含重复的文件选择器设置"));
    }
    let value = format!("{KEY}=ktfm\n");
    if let Some(i) = key
        && lines[i - 1].starts_with(MARK)
    {
        if !enabled {
            let original = lines.remove(i - 1);
            if lines[i - 1] == value {
                lines[i - 1] = serde_json::from_str(original[MARK.len()..].trim())?;
            }
        }
    } else if enabled {
        let i = key.unwrap_or(start + 1);
        let old = key.map_or_else(String::new, |k| lines.remove(k));
        if !lines[start].ends_with('\n') {
            lines[start].push('\n');
        }
        lines.insert(
            i,
            format!("{MARK}{}\n{value}", serde_json::to_string(&old)?),
        );
    }
    Ok(lines.concat())
}

fn roots(name: &str, fallback: &str) -> Vec<PathBuf> {
    env::split_paths(
        &env::var_os(name)
            .filter(|v| !v.is_empty())
            .unwrap_or_else(|| fallback.into()),
    )
    .filter(|p| p.is_absolute())
    .collect()
}

pub fn configure(enabled: bool) -> Result<Option<Change>> {
    let base = BaseDirs::new().ok_or(Error::NoConfigDir)?;
    let dir = base.config_dir().join("xdg-desktop-portal");
    let mut names: Vec<_> = env::var("XDG_CURRENT_DESKTOP")
        .unwrap_or_default()
        .split(':')
        .filter(|s| !s.is_empty() && !s.contains('/'))
        .map(|s| format!("{}-portals.conf", s.to_ascii_lowercase()))
        .collect();
    names.push("portals.conf".into());
    let data = roots("XDG_DATA_DIRS", "/usr/local/share:/usr/share");
    if enabled
        && !data
            .iter()
            .any(|p| p.join("xdg-desktop-portal/portals/ktfm.portal").is_file())
    {
        return Err(Error::ChooserNotInstalled);
    }
    let mut dirs = roots("XDG_CONFIG_DIRS", "/etc/xdg");
    dirs.extend([PathBuf::from("/etc"), base.data_dir().to_owned()]);
    dirs.extend(data);
    change(&dir, &names, &dirs, enabled)
}

fn change(dir: &Path, names: &[String], dirs: &[PathBuf], enabled: bool) -> Result<Option<Change>> {
    let path = names
        .iter()
        .map(|n| dir.join(n))
        .find(|p| p.is_symlink() || p.exists())
        .unwrap_or_else(|| dir.join(&names[0]));
    let before = read(&path)?;
    if before.is_none() && !enabled {
        return Ok(None);
    }
    // Portal 只读取首个匹配文件，新建用户配置时需复制原来生效的默认值。
    let after = if let Some(text) = before.as_deref() {
        let updated = edit(text, enabled)?;
        // 关闭时和开启时的副本比较，系统升级不会让旧的用户副本继续遮盖新默认值。
        let unmodified = updated
            .strip_prefix(CREATED)
            .and_then(|rest| rest.split_once('\n'))
            .is_some_and(|(saved, body)| {
                serde_json::from_str::<String>(saved).is_ok_and(|original| original == body)
            });
        (enabled || !unmodified).then_some(updated)
    } else {
        let source = dirs
            .iter()
            .flat_map(|d| {
                names
                    .iter()
                    .map(move |n| d.join("xdg-desktop-portal").join(n))
            })
            .find(|p| p.is_file());
        let inherited = source
            .map(fs::read_to_string)
            .transpose()?
            // 没有任何配置时不写 default，其他 Portal 仍按 Portal 自身的旧规则选择后端。
            .unwrap_or_else(|| "[preferred]\n".to_owned());
        let managed = edit(&inherited, true)?;
        Some(format!(
            "{CREATED}{}\n{managed}",
            serde_json::to_string(&inherited)?
        ))
    };
    if before == after {
        return Ok(None);
    }
    fs::create_dir_all(dir)?;
    let change = Change {
        path,
        before,
        after,
    };
    change.apply()?;
    Ok(Some(change))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn user_override_inherits_defaults_and_rolls_back() -> Result<()> {
        let root = env::temp_dir().join(format!("ktfm-test-portal-{}", std::process::id()));
        let dir = root.join("user");
        let defaults = root.join("xdg-desktop-portal");
        fs::create_dir_all(&defaults)?;
        let names = ["gnome-portals.conf".to_owned(), "portals.conf".to_owned()];
        let file = dir.join(&names[0]);
        let system = "[preferred]\ndefault=gnome;gtk;\n";
        fs::write(defaults.join(&names[0]), system)?;
        let apply = |enable| change(&dir, &names, std::slice::from_ref(&root), enable);
        let first = apply(true)?.unwrap();
        assert!(fs::read_to_string(&file)?.contains("default=gnome;gtk;"));
        first.rollback()?;
        assert!(!file.exists());
        apply(true)?;
        fs::write(defaults.join(&names[0]), "[preferred]\ndefault=gtk\n")?;
        apply(false)?;
        assert!(!file.exists());
        apply(true)?;
        assert!(fs::read_to_string(&file)?.contains("default=gtk"));
        let local = fs::read_to_string(&file)? + "# local\n";
        fs::write(&file, local)?;
        apply(false)?;
        assert!(fs::read_to_string(&file)?.contains("# local"));
        fs::remove_file(&file)?;
        let user_file = dir.join(&names[1]);
        fs::write(&user_file, "[preferred]\ndefault=wlr\n")?;
        let update = apply(true)?.unwrap();
        assert!(!file.exists());
        fs::write(&user_file, system)?;
        assert!(update.rollback().is_err());
        assert_eq!(fs::read_to_string(&user_file)?, system);
        fs::remove_file(&user_file)?;
        // 没有系统配置时只接管文件选择器，不替其他 Portal 指定默认后端。
        change(&dir, &names, &[], true)?;
        let created = fs::read_to_string(&file)?;
        assert!(created.contains(&format!("{KEY}=ktfm\n")));
        assert!(!created.contains("default="));
        apply(false)?;
        assert!(!file.exists());
        fs::remove_dir_all(root)?;
        Ok(())
    }

    #[test]
    fn override_preserves_other_portals_and_restores_previous_choice() -> io::Result<()> {
        for old in [
            "[preferred]\ndefault=wlr\n# keep\n",
            "[preferred]\ndefault=gnome;gtk;\norg.freedesktop.impl.portal.FileChooser = gtk;gnome;",
        ] {
            let new = edit(old, true)?;
            assert!(new.contains(&format!("{KEY}=ktfm\n")));
            assert_eq!(edit(&new, true)?, new);
            assert_eq!(edit(&new, false)?, old);
            let external = new.replace("=ktfm\n", "=other\n");
            assert!(edit(&external, false)?.contains("=other\n"));
        }
        Ok(())
    }
}
