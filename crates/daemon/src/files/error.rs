//! 文件操作的可本地化错误。通过 `io::Error` 携带，保留原来的错误类别。
use std::path::PathBuf;

#[derive(Debug, thiserror::Error)]
pub enum FileError {
    #[error("请输入有效的文件名")]
    InvalidName,
    #[error("比较后源文件或目标目录已变化，请重新比较")]
    CompareChanged,
    #[error("不能将目录放入自身或子目录")]
    RecursiveMove,
    #[error("复制期间文件已变化，请重新比较")]
    CopyChanged,
    #[error("源项目或其内容在移动期间发生变化")]
    MoveChanged,
    #[error("源项目或其内容已变化")]
    ContentChanged,
    #[error("源项目已变化，请重新选择")]
    ItemChanged,
    #[error("源文件已变化，请重新选择")]
    FileChanged,
    #[error("冲突项目已变化")]
    ConflictChanged,
    #[error("目标目录已变化或位于源目录内")]
    InvalidDestination,
    #[error("源目录已变化")]
    SourceChanged,
    #[error("目标目录已变化")]
    DestinationChanged,
    #[error("回收站项目已变化，请重新选中后再试")]
    TrashChanged,
    #[error("项目已变化，请重新选中后再删除")]
    DeleteChanged,
    #[error("回收站项目的原位置无效")]
    InvalidTrashPath,
    #[error("原目录已变化，无法撤销")]
    UndoFolderChanged,
    #[error("项目已变化，无法撤销")]
    UndoItemChanged,
    #[error("目录包含循环挂载")]
    MountLoop,
    #[error("预览后源项目已变化")]
    PreviewChanged,
    #[error("无法修改根目录名称")]
    RenameRoot,
    #[error("文件名不是有效的 UTF-8")]
    InvalidUtf8,
    #[error("编号过大")]
    NumberOverflow,
    #[error("请使用 {{num}} 或 {{num:03}}")]
    NumberFormat,
    #[error("源项目已变化，请重新选择：{}", .0.display())]
    ChangedPath(PathBuf),
    #[error("目标重复：{}", .0.display())]
    DuplicateTarget(PathBuf),
    #[error("目标已存在：{}", .0.display())]
    TargetExists(PathBuf),
}
