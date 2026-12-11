//! 最小 `arboard` shim —— 供 NoteCraft 鸿蒙移植在无系统剪贴板 API 的环境里编译。
//!
//! 鸿蒙上系统剪贴板由 ArkTS（pasteboard）/ 原生层持有，Rust GUI 侧
//! `crates/ui-egui/src/clipboard.rs` 只按 API 形状被调用。`Clipboard::new()` 恒失败
//! （`Err`），于是 `clipboard::open()` 返回 `Err`，main 构造序列回退
//! `clipboard::Unavailable`（上游自带的「剪贴板不可用」板），语义正确：
//! 复制/粘贴动作报告不可用，不读不写任何地方。
//!
//! API 面与 `clipboard.rs` 的实际调用精确对齐：
//! - `Clipboard::new() -> Result<Clipboard, Error>`（`clipboard.rs:74/149/214/247`）
//! - `Error::ClipboardOccupied`（`clipboard.rs:153-154` 按值匹配）
//! - `board.get_image() -> Result<ImageData<'static>, Error>`（`clipboard.rs:151`）
//! - `board.get_text() -> Result<String, Error>`（`clipboard.rs:255`）
//! - `board.set_text(String) -> Result<(), Error>`（`clipboard.rs:214` 闭包）
//! - `board.set_image(ImageData { width, height, bytes }) -> Result<(), Error>`（`clipboard.rs:189`）
//! - `board.set().html(String, Option<String>) -> Result<(), Error>`（`clipboard.rs:196`）
//! - `board.get().html() -> Result<String, Error>`（`clipboard.rs:262`）
//!
//! 任务 #4 会把剪贴板改道 ArkTS pasteboard（宿主缝）；在那之前一切读写都报告不可用。

/// 剪贴板错误。`ClipboardOccupied` 被 `clipboard.rs` 按值匹配（重试逻辑）；
/// 其余错误经 `Display` 进日志（`log::warn!("{e}")`、`to_string()`）。
#[derive(Debug)]
pub enum Error {
    /// 另一程序短暂持有剪贴板（上游重试逻辑匹配此变体）。
    ClipboardOccupied,
    /// 此平台没有可用的系统剪贴板（Rust 侧直接访问不可达）。
    Unavailable,
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::ClipboardOccupied => write!(f, "the clipboard is held open by another program"),
            Error::Unavailable => write!(f, "clipboard is not available on this platform"),
        }
    }
}

impl std::error::Error for Error {}

/// 剪贴板上的图片。`width` / `height` 为 `usize`，`bytes` 为 `Cow<[u8]>`
/// （`clipboard.rs:189` 构造 `Cow::Owned`，`:151` 经 `into_owned()` 取出）。
#[derive(Clone, Debug)]
pub struct ImageData<'a> {
    pub width: usize,
    pub height: usize,
    pub bytes: std::borrow::Cow<'a, [u8]>,
}

/// 写入句柄：`board.set().html(html, Some(text))`（`clipboard.rs:196`）。
pub struct SetWriter;

impl SetWriter {
    /// 鸿蒙上写入走 ArkTS pasteboard（任务 #4）；现在仅接受并报告不可用。
    pub fn html(&mut self, _html: String, _text: Option<String>) -> Result<(), Error> {
        Err(Error::Unavailable)
    }
}

/// 读取句柄：`board.get().html()`（`clipboard.rs:262`）。
pub struct GetReader;

impl GetReader {
    /// 鸿蒙上读取走 ArkTS pasteboard（任务 #4）；现在恒为空。
    pub fn html(&mut self) -> Result<String, Error> {
        Err(Error::Unavailable)
    }
}

/// 系统剪贴板。鸿蒙上 `new()` 恒失败，令 `clipboard::open()` 回退 `Unavailable` 板。
pub struct Clipboard;

impl Clipboard {
    /// 鸿蒙上无法从 Rust 直接访问系统剪贴板：返回错误。
    pub fn new() -> Result<Clipboard, Error> {
        Err(Error::Unavailable)
    }
    pub fn get_image(&mut self) -> Result<ImageData<'static>, Error> {
        Err(Error::Unavailable)
    }
    pub fn get_text(&mut self) -> Result<String, Error> {
        Err(Error::Unavailable)
    }
    pub fn set_text(&mut self, _text: String) -> Result<(), Error> {
        Err(Error::Unavailable)
    }
    pub fn set_image(&mut self, _image: ImageData<'_>) -> Result<(), Error> {
        Err(Error::Unavailable)
    }
    /// 富文本写入入口（`set().html(..)`）。
    pub fn set(&mut self) -> SetWriter {
        SetWriter
    }
    /// 富文本读取入口（`get().html()`）。
    pub fn get(&mut self) -> GetReader {
        GetReader
    }
}