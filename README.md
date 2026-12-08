## Feature

- 多标签
- 分栏
- 可配置
  - 双击空白处返回上一级
  - 快捷键
  - 视图（网格/列表）
  - 删除（直接删除、放入回收站）
  - 显示隐藏文件
  - 单击进入文件夹/双击进入文件夹
  - 启动时打开的目录
  - 自动解压
  - 空白区域双击操作
  - 空白区域单击操作
  - 中键点击标签页操作（默认关闭）
  - 中键点击文件夹操作
  - Ctrl+鼠标滚轮操作（默认缩放）
  - 拖拽之后的放置策略
- 书签
-

## Linux 构建

仓库在 `rust-toolchain.toml` 中固定 Rust 1.100.0。使用 rustup 运行 Cargo 时，会自动选择该版本，并在缺失时安装工具链、Clippy 和 rustfmt。

用 `cargo fmt-module` 格式化代码并按模块整理导入，用 `cargo fmt-module --check` 检查格式。

「打开方式」通过 GIO 查询并启动桌面应用。构建时需要安装 GIO 开发文件，并确保 `pkg-config --modversion gio-2.0` 能找到它。

解压功能使用 libarchive，构建时需要安装对应的开发包（例如 Fedora 的 `libarchive-devel` 或 Debian 的 `libarchive-dev`）。默认双击压缩包时就地解压，可在「偏好设置 → 操作行为」改为用默认应用打开。

优先考虑运行性能时，使用 `cargo build -p gui --profile fast`，产物位于 `target/fast/gui`。此配置启用全程序 LTO 和单编译单元优化，关闭调试信息并移除可裁剪的符号。

## 自定义文件图标

把 SVG 或 PNG 放在 ktfm 配置目录的 `icons/` 子目录里。Linux 默认是
`~/.config/ktfm/icons/`，设置了 `XDG_CONFIG_HOME` 时则是
`$XDG_CONFIG_HOME/ktfm/icons/`。新增或替换后重启 ktfm 即可，无需重新编译。

- 图标文件名用小写扩展名，例如 `pdf.svg` 匹配 `.pdf`，`tar.zst.png` 匹配 `.tar.zst`。
- 也可以用 MIME 名称，把斜杠换成连字符，例如 `text-markdown.svg`，或只用子类型，例如 `markdown.svg`。
- 想让图标随 ktfm 一起发布，把同样命名的文件放到仓库的 `assets/icons/`，下次构建会自动打包。

网格中的缩略图优先显示。文件图标依次使用用户图标、随程序发布的图标、系统主题图标以及内置的通用图标。

## 媒体缩略图

Linux 上默认使用 Nautilus 同款的 GNOME 缩略图工厂，按 MIME 类型为图片和视频选择系统助手。系统缺少工厂或无法生成预览时可回退到 FFmpeg。在「偏好设置 → 视图」可关闭 GNOME 工厂。两种方式都复用桌面的共享缩略图缓存。

用 `RUST_LOG=ktfm_perf=debug cargo run -p gui --profile fast` 可查看标签切换、缓存读取和缩略图生成耗时。

## 快速预览

Linux 上安装 GNOME Sushi 后，在文件列表或网格中选中文件并按空格，
即可预览 PDF、图片、视频等 Sushi 支持的内容；选中文件夹时按空格打开属性。
再次按空格关闭文件预览。此快捷键可在「偏好设置 → 快捷键」中修改，
文件属性仍可使用 Alt+Enter。
