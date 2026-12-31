# Changelog

[简体中文](docs/CHANGELOG_CN.md) · [Back to ktfm](README.md)

## v0.4.2

### Added

- Right-click a file in search results, **Recent** or a tag view and choose **Show in Folder** to open its parent folder and select the file.
- In the system file chooser, paths in the path bar and Save file name field now accept `~` and relative paths, and Save dialogs preselect the file name stem.

### Fixed

- The selected item size in the status bar no longer flickers back to "Calculating size…" while files in the current folder are being written.
- The system file chooser now picks up theme, language and font changes without signing out, asks for confirmation when saving over a symlink to an existing file, and avoids setting a catch-all Portal default when creating a new Portal config.

## v0.4.1

### Added

- Use ktfm as the system file chooser for apps using XDG Desktop Portal. Enable **Preferences → General → Use ktfm for system file dialogs**, then sign out and back in. The chooser supports opening files and folders, saving, file type filters, hidden files, multiple selection, bookmarks and creating folders. Turning the switch off restores your previous file chooser.
- In **Preferences → General → Handle “Show in Folder” requests**, choose **Off**, **While running** or **Always**. **Always** lets apps such as Chrome start ktfm on demand. ktfm also takes over the service automatically when another file manager releases it.

### Changed

- The folder context menu now lists Open, Cut, Copy, Paste, Rename and Trash first.

### Fixed

- Files passed through desktop launchers or the command line are now revealed and selected in their folder.
- Custom scripts whose executable is missing from ktfm's `PATH` are now found through the `PATH` of your interactive shell.
- The add and edit buttons for scripts stay active while preferences autosave.
- Copied or cut files remain available to other apps for 12 seconds after the last window closes.

## v0.4.0

### Added

- Press `Ctrl+L` to edit the current path, `Ctrl+H` to toggle hidden files in the active pane, or `/` to filter names in the current folder. All three shortcuts are configurable.
- From the address bar, press `↓` or `Home` to select the first search or filter result and `End` to select the last. `Home` and `End` also work in the file area.

### Changed

- Scrollbars in list and grid views now fade out after scrolling stops.
- Batch rename now shows original and new names side by side and highlights the characters that change.
- The command palette shows keyboard hints. Empty folders, empty search results and an empty trash now offer guidance.
- Click a blank area in the file view or switch panes to close an empty search field.
- A clearer border marks the focused pane. The split layout now supports up to three columns with two panes per column.
- Directory views share more data to reduce memory use. Visible thumbnails take priority over background work, and FFmpeg previews spend less time waiting for the process to exit.

### Fixed

- Returning to a folder after moving files out of it no longer briefly shows the old file list.
- The title bar divider stays aligned in narrow windows.

### Removed

- Removed **Compare Folders** and **Copy all missing files** from the command palette. Cross-pane copy (`F5`) and move (`F6`) remain available.

## v0.3.2

### Added

- Show skipped update versions in **Preferences → General** with a **Stop ignoring** button, and always open the update dialog on manual update checks.
- Format release notes headings and bullet lists in the update dialog with contextual status icons.
- Add entry search filtering and an **Extract here** button to the archive preview dialog.
- Support `KTFM_CURRENT_VERSION` in debug builds to test updates without editing `Cargo.toml`.

### Maintenance

- Split update backend logic out of `desktop.rs` into a dedicated `updates.rs` module and add a test rejecting path-traversal asset names.

## v0.3.1

### Added

- Automatically open the update dialog when a new non-ignored release is found, replacing the top banner.
- Support in-app Linux self-update: download the matching package over HTTPS, verify its SHA-256 against `SHA256SUMS`, install via `pkexec` (`apt`/`dnf`/`pacman`), and restart ktfm when finished, while keeping manual command fallback on failure.

## v0.3.0

### Added

- Add an in-app update details dialog showing version changes, release notes, a copyable OS/arch-matched install command, package download links, and a "Skip this version" preference.
- Switch between English, Simplified Chinese and the system default in **Preferences → General** without restarting ktfm.
- Find shortcut actions by English or Chinese name in the command palette and shortcut settings.
- Preview archive contents without extracting via the command palette (**Preview Archive Contents**) or the archive context menu.
- Support swapping and rotating conflicting target names in batch rename with two-stage temporary staging and undo support.
- Add `-h`/`--help`, `-V`/`--version`, and `--` argument handling on the command line.
- Add an English website page, MIT license, bilingual security policy, and bilingual issue templates.
- Add a redesigned bilingual website with a `keypop` shortcut demo video, a context menu preferences screenshot, lazy-loaded video playback, and automatic latest-release download links.
- Add a regular CI workflow running translation checks, formatting, clippy and tests.

### Fixed

- Automatically append `_1`, `_2`, ... when creating a new folder or document whose default name already exists.
- Replace the terminal close prompt with a keyboard-navigable confirmation dialog, and close idle terminals without prompting.
- Close the command palette by pressing its shortcut again or clicking the backdrop, and close Preferences with `Esc` when not inside a sub-interaction.
- Update website download links to `v0.2.0`, prevent the dark-mode hero image flash, remove the black video border, fix tour card centering and language-switch layout shift, and fix lightbox dialog click handling.

### Maintenance

- Unified workspace crate versions and license metadata, and split large `job`, `browser`, `preferences`, and `thumbnails` modules.

## v0.2.0

### Added

- Copy, cut and paste files between ktfm and other Linux applications.
- Explore the redesigned website with demos recorded in ktfm. The app and website now use the same icon.

### Fixed

- The sidebar now scrolls through long lists of storage devices.
- Path completion shows all suggestions and completes the directory itself before suggesting its children.

### Maintenance

- Updated gpui-kit to 1.1.0 and refreshed workspace dependencies.
