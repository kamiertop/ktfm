# ktfm 速查

[中文首页](README_CN.md) · [English](guide.md) · [配置](#配置) · [自定义脚本](#自定义脚本) · [Linux 打包](#linux-打包)

以下为主分支默认设置。语言切换和双语命令搜索尚未包含在 `v0.2.0` 中。

## 窗格与会话

`ktfm . ~/Downloads` 在两个标签页打开目录。每个标签页最多六个窗格。

| 按键 | 行为 |
| --- | --- |
| `Ctrl+方向键` / `Alt+方向键` | 向指定方向分栏 / 切换焦点 |
| `Ctrl+Shift+W` / `Ctrl+Shift+T` | 关闭当前窗格 / 恢复最近关闭的标签页及布局（每窗口保留十个） |
| `Alt+Shift+←` / `Alt+Shift+→` | 在当前窗格后退 / 前进。锁定目录后，导航会打开新标签页 |
| `Ctrl+Shift+P` | 命令面板，支持双语搜索快捷键动作、收藏命令及运行匹配选区的脚本 |
| <kbd>Ctrl</kbd> + <kbd>&#96;</kbd> | 在当前目录启动终端。再次按键只隐藏终端，切换目录不改变已有 Shell 的工作目录 |

**恢复会话**自动保存日常布局，显式传入路径启动不会覆盖它。**命名工作区**只在手动保存时更新，加载会替换整个窗口的布局。先退出所有终端（包括隐藏的）并等待文件任务结束。搜索、选区和终端进程不随布局恢复。

## 搜索与重命名

- `Ctrl+L` 选中当前路径，输入新路径后按 `Enter` 打开。`Ctrl+H` 切换当前窗格的隐藏文件显示。
- 在文件区按 `/`，输入名称即可过滤当前目录，不搜索子目录。按 `Esc` 清除过滤。
- `Ctrl+F` 后用 `Tab` 切换文件名和内容搜索。路径输入时 `Tab` 用于补全，点击 **rg** 可直接搜内容。内置 ripgrep 库，默认搜索 Git 忽略的文件。扩展名和排除目录分别接受 `rs,toml`、`target,node_modules`。
- 地址栏搜索或过滤出结果后，按 `↓` 或 `Home` 进入文件区并选中首项，按 `End` 选中末项。继续用方向键选择，按 `Enter` 打开。
- `Ctrl+G` 按 glob 选择可见条目，区分大小写，支持 `*.{rs,toml}` 和 `report-??.pdf`。`Ctrl+I` 反选。
- `Ctrl+Alt+C` 按显示顺序复制绝对路径，每行一条，会替换剪贴板中的待粘贴文件。右键菜单另有相对路径和 URI。

同目录多选后按 `F2`。编号按预览排序，先查找替换，再套用模板和大小写规则。文件保留最后一个扩展名，目录使用完整名称。

| 模板 | 参数 | 结果 |
| --- | --- | --- |
| `{stem}_{num:03}` | 起始 1，步长 1 | `go.svg` → `go_001.svg` |
| `icon-{num}` | 起始 10，步长 10 | `icon-10.svg`、`icon-20.svg` |
| `{stem}` | 正则 `^icon-(.+)$` 替换为 `$1-dark` | `icon-home.svg` → `home-dark.svg` |

目标已存在时不能直接交换文件名。部分成功时，`Ctrl+Z` 可一次撤销成功项。

## 文件任务

`F5` 复制、`F6` 移动到同一标签页的其他窗格，源和目标须为不同的普通目录。`Ctrl+D` 在原目录创建副本，不占用剪贴板。

- **失败重试**　在命令面板打开「文件任务与历史」。重试复制会重新读取原路径，仅处理目标明确的顶层失败项。目录合并内部失败、取消、移动和删除需手动核对。
- **删除与撤销**　默认 `Delete` 移入回收站。`Ctrl+Delete` 和回收站内删除不可撤销。脚本、终端、链接及权限变更不进入撤销记录。
- **归档**　右键压缩支持 ZIP、7z、TAR 及 GZ、BZ2、XZ、ZST 压缩的 TAR，ZIP 和 7z 可加密。双击默认就地解压，右键解压可指定目录。

## 配置

`Ctrl+P` 打开偏好设置。手动编辑前退出 ktfm，将所需字段合并到已有配置节。

| 路径（XDG 默认值） | 内容 |
| --- | --- |
| `~/.config/ktfm/config.toml` | 偏好设置、快捷键、自定义脚本 |
| `~/.config/ktfm/workspace.toml` | 会话、工作区、书签、收藏、最近访问 |
| `~/.config/ktfm/icons/` | 自定义图标，如 `pdf.svg`、`text-markdown.svg`，重启生效 |
| `~/.local/share/ktfm/tags.db` | 标签与路径关联，迁移时一并复制数据库配套文件 |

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

`language` 可选 `system`、`english`、`chinese_simplified`。快捷键省略字段沿用默认值，`[]` 解除绑定，作用域重叠时不能重复绑定。关闭最近访问会清空记录。上例将双击压缩包改为交给默认应用处理。

### 自定义脚本

在「偏好设置 → 自定义脚本」添加，或在 `config.toml` 末尾追加。每项使用唯一非零 UUID，编辑时保留原 ID。

```toml
[[custom_actions]]
id = "cbca7dde-b403-4caf-872e-ad6d91514cba"
name = "用 GIMP 编辑"
command = "gimp"
target = "file"
extensions = ["jpg", "jpeg", "png"]
args = ["{path}"]
```

程序可以填写绝对路径或可执行文件名。在 Linux 上，ktfm 先查找自身的 `PATH`。如果找不到程序名，会启动 `$SHELL` 的交互式会话读取 `PATH`，并在查找成功后将该路径传给脚本。Shell 别名和函数不能作为程序名。

单选匹配项时脚本出现在右键菜单和命令面板。`target` 可选 `file`、`directory`、`any`。扩展名不带点，忽略 ASCII 大小写。工作目录为选中项的父目录。`args` 每项是独立参数，支持 `{path}`、`{parent}`、`{name}`、`{stem}`，不经 Shell 展开。

### 桌面集成

- 安装桌面入口后，可用 `xdg-mime default io.github.kamiertop.ktfm.desktop inode/directory` 设置目录关联。
- 在「偏好设置 → 通用 → 接收『在文件夹中显示』请求」中选择「关闭」「仅运行时」或「始终」。选择「始终」后，Chrome 等应用可以按需启动 ktfm 并选中目标文件，不会额外恢复上次会话。
- 「始终」会为当前用户创建 `$XDG_DATA_HOME/dbus-1/services/org.freedesktop.FileManager1.service`。数据目录默认为 `~/.local/share`。ktfm 会保留已有的其他服务文件。移动或卸载 ktfm 前，请先切换到其他模式，以移除 ktfm 创建的激活文件。
- 如果其他文件管理器占用 `org.freedesktop.FileManager1` 且不允许替换，ktfm 会在服务释放后自动接管。
- 安装包含 Portal 组件的软件包后，在「偏好设置 → 通用」开启「使用 ktfm 作为系统文件选择器」，然后退出桌面会话并重新登录。使用 XDG Desktop Portal 的应用会通过 ktfm 选择本地文件、文件夹和保存位置。应用自带的对话框不受影响。
- 双击进入文件夹，按 Ctrl+L 编辑路径，按 Ctrl+H 显示隐藏文件。应用允许多选时可用 Ctrl 或 Shift 配合点击。通过下拉菜单切换文件类型。侧栏列出常用目录和目录书签，点击「新建文件夹」后输入名称即可创建并进入目录。批量保存时，确认覆盖前可滚动查看所有同名文件。
- 关闭开关会恢复之前的文件选择器设置。卸载前请关闭开关并重新登录。
- 空格预览文件依赖 GNOME Sushi。缩略图优先使用 GNOME 缩略图工厂，失败时回退到 FFmpeg。

## Linux 打包

安装[构建依赖](README_CN.md#linux-构建)、Python 3.11+、binutils、desktop-file-utils 和 nFPM。未安装 nFPM 时可用 Go 执行第一行。

```bash
GOBIN="$PWD/target/tools" go install github.com/goreleaser/nfpm/v2/cmd/nfpm@v2.43.4
bash build/package.sh
```

脚本使用 `fast` 配置，在 x86-64 或 ARM64 主机上原生构建。可追加 `rpm`、`deb` 或 `arch` 指定格式。在 `target/packages/<版本>/<架构>/` 下执行 `sha256sum -c SHA256SUMS` 校验。目标系统 glibc 较旧时需在兼容环境中构建。

发布前同步 GUI 版本、锁文件和两份更新日志的 `## vX.Y.Z` 标题。[发布流程](../.github/workflows/packages.yml) 按标签提取[英文日志](../CHANGELOG.md)中对应的二级标题章节。
