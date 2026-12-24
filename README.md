<div align="center">
  <img src="build/ktfm.svg" width="76" alt="">
  <h1>ktfm</h1>
  <p><strong>A Linux file manager with split panes, content search and a built-in terminal.</strong></p>
  <p>
    <strong>English</strong> · <a href="docs/README_CN.md">简体中文</a>
  </p>
  <p>
    <a href="https://github.com/kamiertop/ktfm/releases/latest">Download</a> ·
    <a href="https://kamiertop.github.io/ktfm/">Demos</a> ·
    <a href="docs/guide.md">User guide</a> ·
    <a href="CHANGELOG.md">Changelog</a>
  </p>
</div>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/screenshots/split-en-dark.png">
  <img src="docs/screenshots/split-en.png" width="100%" alt="Four tabs and five demo drives in ktfm. The Atlas tab shows a file list and Bash terminal on the left, with SVG previews on the right.">
</picture>

Browse source files and run Git commands in the left pane while keeping the exported icons in view on the right. Each tab supports up to six panes. Save the window as a workspace to restore your folders, split ratios, views and zoom levels.

## Install

Get the package for your distribution and CPU from [GitHub Releases](https://github.com/kamiertop/ktfm/releases/latest). Run the matching command in the download folder, replacing the example filename with the one you downloaded.

| Distribution | x86-64 example | ARM64 package suffix |
| --- | --- | --- |
| Debian / Ubuntu | `sudo apt install ./ktfm_0.2.0-1_amd64.deb` | `_arm64.deb` |
| Fedora | `sudo dnf install ./ktfm-0.2.0-1.x86_64.rpm` | `.aarch64.rpm` |
| Arch Linux / Arch Linux ARM | `sudo pacman -U ./ktfm-0.2.0-1-x86_64.pkg.tar.zst` | `-aarch64.pkg.tar.zst` |

Launch **ktfm** from the app menu, run `ktfm .` to open the current folder, or pass several folders to open them in separate tabs.

> **On the main branch** · English and Simplified Chinese are available under **Preferences → General → Language** (<kbd>Ctrl</kbd> + <kbd>P</kbd>). The screenshots show this development version. For English support before the next release, [build from source](#build-from-source).

## Try it in two panes

1. **Open a second folder.** Press <kbd>Ctrl</kbd> + <kbd>→</kbd> to split right, then navigate to the destination. Use <kbd>F5</kbd> to copy or <kbd>F6</kbd> to move selected items to another pane.
2. **Find a line of code.** Press <kbd>Ctrl</kbd> + <kbd>F</kbd>, type a word and click **rg**. Narrow results to `rs,toml`, exclude `target`, then select a file to preview up to three matching lines. Click a snippet to open it in a supported editor.
3. **Rename a set of files.** Press <kbd>Ctrl</kbd> + <kbd>G</kbd>, enter `*.svg`, then press <kbd>F2</kbd> with multiple files selected. Preview `{stem}_{num:03}` to turn `go.svg` into `go_001.svg` before applying the changes.

| Search inside files | Preview a batch rename |
| :---: | :---: |
| [![Content search with a highlighted match](docs/screenshots/search-en.png)](docs/screenshots/search-en.png) | [![Original names next to numbered SVG filenames](docs/screenshots/batch-en.png)](docs/screenshots/batch-en.png) |

## Keyboard shortcuts

Open the command palette with <kbd>Ctrl</kbd> + <kbd>Shift</kbd> + <kbd>P</kbd>. Search for a shortcut action in either language, or choose **Manage Favorite Commands** to pin frequently used actions to the top.

| Action | Default |
| --- | --- |
| New tab / reopen a closed tab | `Ctrl+T` / `Ctrl+Shift+T` |
| Split in a direction / close the current pane | `Ctrl+Arrow` / `Ctrl+Shift+W` |
| Select by pattern / invert selection | `Ctrl+G` / `Ctrl+I` |
| Duplicate / undo a supported file operation | `Ctrl+D` / `Ctrl+Z` |
| Copy absolute paths | `Ctrl+Alt+C` |
| Preview a file with GNOME Sushi / inspect a folder | `Space` |
| Open terminal | <kbd>Ctrl</kbd> + <kbd>&#96;</kbd> |
| Configure shortcuts | `Ctrl+P` → **Shortcuts** |

The [user guide](docs/guide.md) covers comparing folders, retrying failed copies, adding scripts, creating archives and configuring desktop integration.

## Build from source

ktfm uses Rust and GPUI. Install rustup and the Linux build dependencies. On Ubuntu 24.04, run the following commands in a terminal.

```bash
sudo apt install build-essential git pkg-config libglib2.0-dev libarchive-dev \
  libxkbcommon-x11-dev libxcb1-dev libwayland-dev libvulkan-dev \
  libfontconfig1-dev libssl-dev libclang-dev

git clone https://github.com/kamiertop/ktfm.git
cd ktfm
cargo run --locked -p gui
```

The repository pins the Rust toolchain. For an optimized binary, run `cargo build --locked -p gui --profile fast` and launch `target/fast/gui`. See [packaging and checks](docs/guide.md#packaging-and-checks) for release builds.

[Report a bug](https://github.com/kamiertop/ktfm/issues) · [Security policy](SECURITY.md) · [Translation files](crates/gui/locales/)
