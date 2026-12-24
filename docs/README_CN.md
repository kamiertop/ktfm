<div align="center">
  <img src="../build/ktfm.svg" width="76" alt="">
  <h1>ktfm</h1>
  <p><strong>一款支持多窗格、文件内容搜索和内置终端的 Linux 文件管理器。</strong></p>
  <p>
    <a href="../README.md">English</a> · <strong>简体中文</strong>
  </p>
  <p>
    <a href="https://github.com/kamiertop/ktfm/releases/latest">下载安装包</a> ·
    <a href="https://kamiertop.github.io/ktfm/">操作演示</a> ·
    <a href="guide_CN.md">使用指南</a> ·
    <a href="CHANGELOG_CN.md">更新日志</a>
  </p>
</div>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="screenshots/split-cn-dark.png">
  <img src="screenshots/split-cn.png" width="100%" alt="ktfm 显示四个标签页和五个模拟设备。Atlas 标签页左侧是项目文件和内置终端，右侧是 SVG 图标预览。">
</picture>

左侧窗格浏览源码，按 Ctrl 和反引号键打开内置终端查看 Git 状态，右侧窗格仍能预览导出的图标。每个标签页最多容纳六个窗格。将窗口保存为工作区，下次就能恢复目录、分栏比例、视图和缩放。

## 安装

从 [GitHub Releases](https://github.com/kamiertop/ktfm/releases/latest) 下载与发行版和处理器架构匹配的安装包。在下载目录中执行相应命令，将示例文件名换成实际下载的文件名。

| 发行版 | x86-64 安装示例 | ARM64 文件名后缀 |
| --- | --- | --- |
| Debian / Ubuntu | `sudo apt install ./ktfm_0.2.0-1_amd64.deb` | `_arm64.deb` |
| Fedora | `sudo dnf install ./ktfm-0.2.0-1.x86_64.rpm` | `.aarch64.rpm` |
| Arch Linux / Arch Linux ARM | `sudo pacman -U ./ktfm-0.2.0-1-x86_64.pkg.tar.zst` | `-aarch64.pkg.tar.zst` |

安装后可从应用菜单启动 **ktfm**，也可以运行 `ktfm .` 打开当前目录。一次传入多个目录时，每个目录会在独立的标签页中打开。

> **主分支新功能** · 按 <kbd>Ctrl</kbd> + <kbd>P</kbd>，在「通用 → 语言」中选择跟随系统、简体中文或 English，即时生效。截图来自开发版，正式发布前可以[从源码构建](#linux-构建)体验。

## 用两个窗格整理一组图标

1. **打开目标目录。** 按 <kbd>Ctrl</kbd> + <kbd>→</kbd> 向右分栏，在新窗格打开导出目录。回到源目录选中文件，按 <kbd>F5</kbd> 复制或 <kbd>F6</kbd> 移动到另一个窗格。
2. **查找引用位置。** 按 <kbd>Ctrl</kbd> + <kbd>F</kbd> 输入图标名称，点击 **rg** 搜索文件内容。可将扩展名限定为 `rs,toml`，排除 `target` 目录。单选结果可预览前三个匹配行，点击片段即可在支持的编辑器中跳到对应行。
3. **统一编号。** 按 <kbd>Ctrl</kbd> + <kbd>G</kbd> 输入 `*.svg`，选中多个文件后按 <kbd>F2</kbd>。套用 `{stem}_{num:03}`，预览中就能看到 `go.svg` 变成 `go_001.svg`，核对后再确认。

| 用英文查找中文命令 | 预览批量重命名 |
| :---: | :---: |
| [![在中文界面输入 split，列出四个分栏方向](screenshots/commands-cn.png)](screenshots/commands-cn.png) | [![逐项对照原文件名与编号后的 SVG 文件名](screenshots/batch-cn.png)](screenshots/batch-cn.png) |

## 常用快捷键

按 <kbd>Ctrl</kbd> + <kbd>Shift</kbd> + <kbd>P</kbd> 打开命令面板。快捷键动作支持中英文搜索，例如输入 `split` 就能找到「向右分栏」。通过「管理收藏操作」可将常用命令置顶。

| 操作 | 默认按键 |
| --- | --- |
| 新建标签页 / 恢复关闭的标签页 | `Ctrl+T` / `Ctrl+Shift+T` |
| 向指定方向分栏 / 关闭当前窗格 | `Ctrl+方向键` / `Ctrl+Shift+W` |
| 按通配符选择 / 反选 | `Ctrl+G` / `Ctrl+I` |
| 创建副本 / 撤销支持的文件操作 | `Ctrl+D` / `Ctrl+Z` |
| 复制绝对路径 | `Ctrl+Alt+C` |
| 用 GNOME Sushi 预览文件 / 查看文件夹属性 | `空格` |
| 打开终端 | <kbd>Ctrl</kbd> + <kbd>&#96;</kbd> |
| 修改快捷键 | `Ctrl+P` →「快捷键」 |

更多操作见[使用指南](guide_CN.md)，包括目录比较、失败重试、自定义脚本、压缩解压和桌面集成。

## Linux 构建

ktfm 使用 Rust 和 GPUI 开发。先安装 rustup，再安装系统依赖。以下命令适用于 Ubuntu 24.04。

```bash
sudo apt install build-essential git pkg-config libglib2.0-dev libarchive-dev \
  libxkbcommon-x11-dev libxcb1-dev libwayland-dev libvulkan-dev \
  libfontconfig1-dev libssl-dev libclang-dev

git clone https://github.com/kamiertop/ktfm.git
cd ktfm
cargo run --locked -p gui
```

仓库已固定 Rust 工具链版本。运行 `cargo build --locked -p gui --profile fast` 构建优化版本，生成的程序位于 `target/fast/gui`。制作安装包请参阅 [Linux 打包](guide_CN.md#linux-打包)。

[反馈问题](https://github.com/kamiertop/ktfm/issues) · [安全政策](../SECURITY.md) · [翻译词典](../crates/gui/locales/)
