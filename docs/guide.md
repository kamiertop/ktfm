# ktfm quick reference

[Home](../README.md) · [简体中文](guide_CN.md) · [Settings](#settings) · [Custom scripts](#custom-scripts) · [Packaging and checks](#packaging-and-checks)

Defaults below follow the main branch. Language switching and bilingual command search are unavailable in `v0.2.0`.

## Panes and sessions

`ktfm . ~/Downloads` opens two tabs. Each tab supports up to six panes.

| Shortcut | Behavior |
| --- | --- |
| `Ctrl+Arrow` / `Alt+Arrow` | Split / move focus in that direction |
| `Ctrl+Shift+W` / `Ctrl+Shift+T` | Close a pane / restore a closed tab with its layout (last ten per window) |
| `Alt+Shift+←` / `Alt+Shift+→` | Back / forward. Navigation in a locked folder opens a new tab |
| `Ctrl+Shift+P` | Search shortcut actions in either language, manage favorites or run scripts matching the selection |
| <kbd>Ctrl</kbd> + <kbd>&#96;</kbd> | Start a terminal in the current folder. Toggling hides the session. Browsing leaves the shell's working directory unchanged |

**Restore Session** saves layouts automatically. Launching with explicit paths leaves the saved session intact. **Named workspaces** update only on manual save and replace the entire window layout when loaded. Exit all shells, including hidden ones, and wait for file jobs to finish before switching. Searches, selections and terminal processes are omitted.

## Search and rename

- Press `Ctrl+L` to select the current path, type a new path and press `Enter` to open it. Press `Ctrl+H` to toggle hidden files in the active pane.
- Press `/` in the file area and type a name to filter the current folder without searching subfolders. Press `Esc` to clear the filter.
- After `Ctrl+F`, use `Tab` to switch between names and contents. For path input, `Tab` completes paths. Click **rg** to force content search. The built-in ripgrep libraries search Git-ignored files by default. Extensions and excluded folders accept lists such as `rs,toml` and `target,node_modules`.
- When search or filter results appear, press `↓` or `Home` to select the first result in the file area, or `End` to select the last one. Press `Enter` to open it.
- `Ctrl+G` selects visible entries using case-sensitive globs such as `*.{rs,toml}` or `report-??.pdf`. `Ctrl+I` inverts the selection.
- `Ctrl+Alt+C` copies absolute paths in display order, one per line, replacing any files on the clipboard. The context menu also offers relative paths and URIs.

Press `F2` with multiple items selected in one folder. Numbering follows preview order. Replacement runs before template and case rules. Files keep their final extension. Folders use the full name.

| Template | Parameters | Result |
| --- | --- | --- |
| `{stem}_{num:03}` | Start 1, step 1 | `go.svg` → `go_001.svg` |
| `icon-{num}` | Start 10, step 10 | `icon-10.svg`, `icon-20.svg` |
| `{stem}` | Regex `^icon-(.+)$` → `$1-dark` | `icon-home.svg` → `home-dark.svg` |

Occupied destinations prevent direct name swaps. After partial success, `Ctrl+Z` undoes all successful renames together.

## File operations

`F5` copies and `F6` moves to another pane in the same tab. Both panes must show distinct regular folders. `Ctrl+D` duplicates in place without touching the clipboard.

- **Retry** — Open **File Operations and History** in the palette. Retry Copy rereads original paths for failed top-level items with known destinations. Check failures inside merged folders, cancellations, moves and deletions manually.
- **Recovery** — `Delete` moves items to Trash by default. `Ctrl+Delete` and deletion from Trash are permanent. Undo history excludes scripts, terminal operations, link creation and permission changes.
- **Archives** — The context menu creates ZIP, 7z, TAR and TAR compressed with GZ, BZ2, XZ or ZST. ZIP and 7z support encryption. Double-click extracts in place by default. Use **Extract** to choose a destination.

## Settings

`Ctrl+P` opens Preferences. For manual edits, quit ktfm and merge fields into existing tables.

| Path (XDG defaults) | Contents |
| --- | --- |
| `~/.config/ktfm/config.toml` | Preferences, shortcuts and custom scripts |
| `~/.config/ktfm/workspace.toml` | Session, workspaces, bookmarks, favorites and recent items |
| `~/.config/ktfm/icons/` | Custom icons such as `pdf.svg` and `text-markdown.svg`, loaded on restart |
| `~/.local/share/ktfm/tags.db` | Tag associations. Include companion database files when migrating |

```toml
[general]
language = "system"

[shortcuts]
copy = ["ctrl-c", "f9"]
new_folder = ["ctrl-shift-n"]
navigate_back = ["alt-shift-left", "mouse-back"]

[view.recent]
enabled = true
limit = 30

[operations]
extract_archives_on_activation = false
```

`language` accepts `system`, `english` or `chinese_simplified`. Omitted shortcuts retain defaults. Use `[]` to unbind. Bindings must be unique across overlapping scopes. Disabling Recent clears its history. The example opens archives with the default application on double-click.

### Custom scripts

Use **Preferences → Custom Scripts** or append to `config.toml`. Give each action a unique non-nil UUID and keep it across edits.

```toml
[[custom_actions]]
id = "cbca7dde-b403-4caf-872e-ad6d91514cba"
name = "Edit with GIMP"
command = "gimp"
target = "file"
extensions = ["jpg", "jpeg", "png"]
args = ["{path}"]
```

Enter an absolute path or an executable name. On Linux, ktfm checks its own `PATH` first. If the name is missing, ktfm reads `PATH` from an interactive session of `$SHELL` and passes that search path to the script when it finds the executable. Shell aliases and functions are not supported.

Matching actions appear in the context menu and palette for a single selection. `target` accepts `file`, `directory` or `any`. Extensions omit dots and ignore ASCII case. The working directory is the item's parent. Each `args` entry passes as one argument without shell expansion. Placeholders include `{path}`, `{parent}`, `{name}` and `{stem}`.

### Desktop integration

- After installing the desktop entry, set the folder association with `xdg-mime default io.github.kamiertop.ktfm.desktop inode/directory`.
- In **Preferences → General → Handle “Show in Folder” requests**, choose **Off**, **While running** or **Always**. The last option lets apps such as Chrome start ktfm on demand and select the requested files without restoring your previous session.
- **Always** creates `$XDG_DATA_HOME/dbus-1/services/org.freedesktop.FileManager1.service` for the current user. The default data directory is `~/.local/share`. ktfm preserves existing service files. Switch away from **Always** before moving or uninstalling ktfm to remove its activation file.
- If another file manager owns `org.freedesktop.FileManager1` and does not allow replacement, ktfm takes over when it releases the service.
- Install a package that includes the portal backend, enable **Preferences → General → Use ktfm for system file dialogs**, then sign out and back in. Apps using XDG Desktop Portal will use ktfm to select local files, folders and save locations. Apps with their own dialogs are unaffected.
- Double-click a folder to enter it. Use Ctrl+L to edit the path and Ctrl+H to toggle hidden files. When the app allows multiple selections, use Ctrl-click or Shift-click. Select a file type from the dropdown. The sidebar lists common folders and folder bookmarks. Use **New folder** to create and enter a directory. When saving multiple files, review the list of existing files before confirming replacement.
- Turn off the switch to restore your previous file chooser. Do this before uninstalling ktfm, then sign out and back in.
- Space previews files through GNOME Sushi. Thumbnails use the GNOME thumbnail factory with FFmpeg as a fallback.

## Packaging and checks

Install the [build dependencies](../README.md#build-from-source), Python 3.11+, binutils, desktop-file-utils and nFPM. Use the first line to install nFPM with Go if needed.

```bash
GOBIN="$PWD/target/tools" go install github.com/goreleaser/nfpm/v2/cmd/nfpm@v2.43.4
bash build/package.sh
```

The script builds natively on x86-64 or ARM64 using the `fast` profile. Append `rpm`, `deb` or `arch` for a single format. Run `sha256sum -c SHA256SUMS` under `target/packages/<version>/<arch>/`. For older glibc targets, build in a compatible environment.

Before tagging, update the GUI version, lockfile and `## vX.Y.Z` headings in both changelogs. The [release workflow](../.github/workflows/packages.yml) extracts the matching level-two section from the [English changelog](../CHANGELOG.md).
