# Changelog

[简体中文](docs/CHANGELOG_CN.md) · [Back to ktfm](README.md)

## Unreleased

### Added

- Switch between English, Simplified Chinese and the system default in **Preferences → General** without restarting ktfm.
- Find shortcut actions by English or Chinese name in the command palette and shortcut settings.
- Preview archive contents without extracting via the command palette (**Preview Archive Contents**).
- Support swapping and rotating conflicting target names in batch rename with two-stage temporary staging and undo support.
- Add `-h`/`--help`, `-V`/`--version`, and `--` argument handling on the command line.
- Add an English website page, MIT license, bilingual security policy, and bilingual issue templates.

### Fixed

- Automatically append `_1`, `_2`, ... when creating a new folder or document whose default name already exists.
- Update website download links to `v0.2.0`, prevent the dark-mode hero image flash, and fix lightbox dialog click handling.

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
