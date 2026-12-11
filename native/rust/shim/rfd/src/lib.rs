//! 最小 `rfd` shim —— 供 NoteCraft 鸿蒙移植在无原生文件对话框的环境里编译。
//!
//! 鸿蒙上文件对话框由 ArkTS（`DocumentViewPicker`，见清单 §41）承载，Rust 侧按 rfd 的
//! API 形状被调用（`font_install.rs`、`app.rs` 的 pick_file/pick_folder/save_file）。
//!
//! 任务 #4 起，picker 不再「恒取消」：shim 提供 **hook 基础设施**——适配层
//! （native/rust/src/lib.rs）经 `set_picker_hook` 注册一个同步回调，把请求转成
//! request-reply 通知给 ArkTS（`{"kind":"open"|"save"|"folder","text":title}`），
//! 阻塞渲染线程等 ArkTS 回包（ac_reply 解析 pending 后回传路径）。hook 未注册时
//! 回退「用户取消」语义（返回 None），与上游取消同效，不崩溃、不写文件。
//!
//! 版本 0.15.0 匹配 workspace.dependencies 的 `rfd = "0.15"`；
//! `xdg-portal` / `tokio` feature 在 Cargo.toml 里空声明以满足 feature 请求。

use std::path::PathBuf;
use std::sync::{OnceLock, RwLock};

/// picker 请求种类：对应 ArkTS receive() 的 kind 分支。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PickKind {
    /// 单文件打开（app.rs 的 pick_file：导入/附加文件）。
    OpenFile,
    /// 多文件打开（font_install.rs:103 的 pick_files）。
    OpenFiles,
    /// 文件夹打开（app.rs:7897/7998 的 pick_folder：选笔记本目录）。
    /// OHOS 无目录选择器，v1 用「所选文件的父目录」近似（见适配层 hook）。
    OpenFolder,
    /// 保存文件（app.rs:7607/11557 的 save_file：导出字节）。
    SaveFile,
}

/// 一次 picker 请求（hook 的入参）。
#[derive(Clone, Debug)]
pub struct PickRequest {
    pub kind: PickKind,
    /// FileDialog::set_title 传入的标题（可能为空）。
    pub title: String,
    /// FileDialog::set_file_name 传入的建议文件名（可能为空）。
    pub file_name: String,
}

/// 同步 picker 回调：返回用户所选路径（None = 用户取消）。
pub type PickerHook = dyn Fn(PickRequest) -> Option<PathBuf> + Send + Sync;

static HOOK: OnceLock<RwLock<Option<Box<PickerHook>>>> = OnceLock::new();

fn hook_slot() -> &'static RwLock<Option<Box<PickerHook>>> {
    HOOK.get_or_init(|| RwLock::new(None))
}

/// 适配层注册 picker hook（ac_init 时调用一次）。重复注册以最后一次为准。
pub fn set_picker_hook(hook: impl Fn(PickRequest) -> Option<PathBuf> + Send + Sync + 'static) {
    if let Ok(mut guard) = hook_slot().write() {
        *guard = Some(Box::new(hook));
    }
}

fn run_hook(request: PickRequest) -> Option<PathBuf> {
    // 单次持读锁调用：hook 只在 ac_init 注册一次，之后无写入者，读锁不会与写者竞争。
    // hook 未注册时返回 None，与「用户取消」同语义。
    // and_then 展平双层 Option：guard 里的 hook 本身返回 Option<PathBuf>。
    match hook_slot().read() {
        Ok(guard) => guard.as_ref().and_then(|hook| hook(request)),
        Err(_) => None,
    }
}

/// 同步文件对话框（`font_install.rs:100`、`app.rs` 多处命中）。
///
/// 字符串参数一律 `impl AsRef<str>`：调用点混用 `&'static str`（`tl_id!`）、
/// `String`（`format!`）与 `&String`（`app.rs:11551` 的 `set_file_name(&default_name)`）。
pub struct FileDialog {
    title: String,
    file_name: String,
}

impl FileDialog {
    pub fn new() -> Self {
        FileDialog {
            title: String::new(),
            file_name: String::new(),
        }
    }
    pub fn set_title(mut self, title: impl AsRef<str>) -> Self {
        self.title = title.as_ref().to_string();
        self
    }
    pub fn add_filter(self, _label: impl AsRef<str>, _exts: &[impl AsRef<str>]) -> Self {
        // OHOS DocumentViewPicker v1 不按扩展名过滤（picker 自身有默认文档视图）。
        self
    }
    pub fn set_file_name(mut self, name: impl AsRef<str>) -> Self {
        self.file_name = name.as_ref().to_string();
        self
    }
    pub fn set_directory(self, _dir: impl AsRef<std::path::Path>) -> Self {
        // DocumentViewPicker 不支持起始目录；忽略。
        self
    }
    /// 鸿蒙上文件选择走 ArkTS picker（宿主缝）：hook 已注册则阻塞等待回包，
    /// 未注册则「用户取消」（None）。
    pub fn pick_file(self) -> Option<PathBuf> {
        run_hook(PickRequest {
            kind: PickKind::OpenFile,
            title: self.title,
            file_name: self.file_name,
        })
    }
    /// 真 rfd 0.15 返回 `Option<Vec<PathBuf>>`（`font_install.rs:103` 以
    /// `let Some(files) = picked else` 解包）；v1 经 OpenFile hook 取回单文件后包一层。
    pub fn pick_files(self) -> Option<Vec<PathBuf>> {
        run_hook(PickRequest {
            kind: PickKind::OpenFiles,
            title: self.title,
            file_name: self.file_name,
        })
        .map(|path| vec![path])
    }
    pub fn pick_folder(self) -> Option<PathBuf> {
        run_hook(PickRequest {
            kind: PickKind::OpenFolder,
            title: self.title,
            file_name: self.file_name,
        })
    }
    pub fn pick_folders(self) -> Option<Vec<PathBuf>> {
        run_hook(PickRequest {
            kind: PickKind::OpenFolder,
            title: self.title,
            file_name: self.file_name,
        })
        .map(|path| vec![path])
    }
    pub fn save_file(self) -> Option<PathBuf> {
        run_hook(PickRequest {
            kind: PickKind::SaveFile,
            title: self.title,
            file_name: self.file_name,
        })
    }
}

/// 消息对话框（`font_install.rs:117` 的 `set_description(..).show()`；
/// `apps/notecraft/main.rs` 的 `fail()` 还用 set_level/set_title，OHOS 不编译该 app，
/// 但保留完整签名以防上游调用面变化）。
pub struct MessageDialog;

impl MessageDialog {
    pub fn new() -> Self {
        MessageDialog
    }
    pub fn set_level(self, _level: MessageLevel) -> Self {
        self
    }
    pub fn set_title(self, _title: impl AsRef<str>) -> Self {
        self
    }
    pub fn set_description(self, _description: impl AsRef<str>) -> Self {
        self
    }
    pub fn set_buttons(self, _buttons: MessageButtons) -> Self {
        self
    }
    /// 鸿蒙上无原生消息框；调用即静默返回（调用方不依赖返回值）。
    pub fn show(self) {}
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MessageLevel {
    Error,
    Warning,
    Info,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MessageButtons {
    Ok,
    OkCancel,
}