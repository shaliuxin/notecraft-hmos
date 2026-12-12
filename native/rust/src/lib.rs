//! NoteCraft 鸿蒙原生适配层（NAPI 入口 + egui-wgpu 渲染集成）。
//!
//! 与 AniCraft 移植不同：AniCraft 上游是单文件模块树（src_upstream/*.rs），适配层必须用
//! `#[path]` 在 crate 根重声明整棵树；NoteCraft 上游本身就是标准 Cargo workspace
//! （crates/* 是独立 crate，经根 Cargo.toml 的 [workspace] 继承），所以本适配层**不需要
//! 模块树声明**：根 Cargo.toml 是二合一清单（[workspace] + [package] notecraft-hmos），
//! 直接 path 依赖 notecraft-ui-egui / notecraft-engine / notecraft-store（上游文件零改动）。
//!
//! 本文件职责：
//! ① ArkTS config 反序列化（`Config` 镜像 entry/src/main/ets/pages/Index.ets 的 NativeConfig
//!    十字段：files/documents/scale/language/systemLocale/displayP3/systemTheme/fullscreen/
//!    deviceType/widthVp）；
//! ② NAPI 入口（ac_init/ac_input/ac_active/ac_attach/ac_resize/ac_detach/ac_frame/
//!    ac_close/ac_reply/ac_open，与 entry/src/main/cpp/bridge.cpp 的 `extern "C"` 声明块
//!    逐符号一致；ac_hilog/ac_request_vsync/ac_set_window_usage 由 bridge.cpp 提供）；
//! ③ 消息通道（SEND → render::run）+ egui 事件中转队列（PENDING_EVENTS：NAPI 线程写入，
//!    渲染线程 drain 后喂 `ctx.run_ui(RawInput, …)`）；
//! ④ Rust→ArkTS 通知回调（notify_arkts，经 C++ napi threadsafe function 切到 ArkTS 线程）。
//!
//! headless 渲染：`NoteCraftApp`（crates/ui-egui/src/app.rs）不硬依赖 eframe——
//! `NoteCraftApp::new(session)` 只要 Session，`show(&mut self, &mut Ui)` 每帧从 ui.ctx()
//! 取上下文，`is_dirty()`/`save()`/`session()` 均 pub。渲染线程在 render.rs。
//!
//! 关窗保存确认（铁律，清单第 1 项）：NoteCraft 会产生未保存的页面编辑。ArkTS 在
//! windowWillClose 里无条件调 native.close() 返回 true 拦截；渲染线程收到 Message::Close
//! 后**不反向推断**，而是向下一帧的 `raw_input.viewports[ROOT].events` 注入
//! `ViewportEvent::Close`，让引擎自己走 `before_close()`（app.rs:2997，save_now 写页）
//! 再决策：引擎发 `ViewportCommand::CancelClose`（app.rs:19957-19959，脏/冲突）= 保留
//! 窗口；未发 = 引擎已保存完毕、允许关闭 → notify("close") → ArkTS terminateSelf。
//! 宿主只**观察**引擎决策（帧后扫 `full_output.viewport_output[ROOT].commands`），
//! 绝不自行判断 dirty 来替代引擎。三段诊断日志见 render.rs。
//!
//! 数据路径（任务 #4 已接线）：ac_init 在 spawn 渲染线程**之前**注入
//! NOTECRAFT_NOTEBOOKS=documents+"/NoteCraft"、NOTECRAFT_SETTINGS=files+"/settings.toml"、
//! LANG=system_locale（craft-i18n 的 system_lang() 在 unix 非 apple/android 分支直接读
//! LANGUAGE→LC_ALL→LC_MESSAGES→LANG，见 craft-libs crates/i18n/src/lib.rs:626-635），
//! 并 create_dir_all 两个目录；上游 `default_notebooks_dir()`/`Settings::default_location()`
//! 在调用时 `env::var_os` 读取，故 spawn 前 set_var 即生效。
//!
//! request-reply 注册表（任务 #4）：notify_arkts(id>0, …) 时登记一个 oneshot 回包槽，
//! ArkTS 经 ac_reply(id, ok, text, …) 回传（文件选择路径 / 剪贴板文本）；C++ bridge.cpp
//! 在回调失败/取消时也会自动 ac_reply(id, false, …)，不会永久挂起渲染线程。

#![allow(dead_code, unused_imports, unused_variables)]
#![allow(clippy::needless_lifetimes)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::too_many_arguments, clippy::type_complexity)]

mod input;
mod render;
mod welcome_notebook;

use serde::Deserialize;
use std::{
    sync::{
        Mutex, OnceLock,
        mpsc::{self, Sender},
    },
    time::Duration,
};

/// 把 `log` crate 的记录转到 hilog：wgpu/wgpu-hal 的 EGL 诊断（平台选择 / surface 创建 /
/// swap 失败）默认没有 logger 就会被丢掉，设备上完全看不见。
#[cfg(target_env = "ohos")]
mod glog {
    use std::ffi::{CString, c_char};

    unsafe extern "C" {
        fn ac_hilog(level: i32, message: *const c_char);
    }

    struct Hilog;

    impl log::Log for Hilog {
        fn enabled(&self, _: &log::Metadata<'_>) -> bool {
            true
        }

        fn log(&self, record: &log::Record<'_>) {
            let level = match record.level() {
                log::Level::Error => 2,
                log::Level::Warn => 1,
                _ => 0,
            };
            let line = format!("[{}] {}: {}", record.level(), record.target(), record.args());
            if let Ok(text) = CString::new(line) {
                // SAFETY: 有效的 NUL 结尾 C 字符串；ac_hilog 只读该指针。
                unsafe { ac_hilog(level, text.as_ptr()) };
            }
        }

        fn flush(&self) {}
    }

    static LOGGER: Hilog = Hilog;

    pub fn install() {
        if log::set_logger(&LOGGER).is_ok() {
            log::set_max_level(log::LevelFilter::Info);
        }
    }
}

/// ArkTS 传入的配置（Index.ets 的 NativeConfig 十字段，字段名经 rename 对齐）。
#[derive(Deserialize)]
#[allow(dead_code)]
struct Config {
    /// 应用沙箱 files 目录（任务 #4 接 NOTECRAFT_NOTEBOOKS/NOTECRAFT_SETTINGS）。
    files: String,
    /// files/Documents 子目录（ArkTS 已 mkdirSync）。
    #[serde(default)]
    documents: String,
    /// 设备密度（ArkTS 的 vp2px(1)）。
    #[serde(default = "default_scale")]
    scale: f32,
    /// 系统语言（i18n.System.getSystemLanguage()，如 zh-Hans）。
    #[serde(default)]
    language: String,
    /// 系统 locale（`zh-Hans-CN` 这类 BCP-47 标签），决定「跟随系统」解析到哪种语言。
    /// ac_init 写入 CRAFT_SYSTEM_LOCALE env，供 sys-locale shim / craft-i18n 解析。
    #[serde(default, rename = "systemLocale")]
    system_locale: String,
    #[serde(default, rename = "displayP3")]
    display_p3: bool,
    #[serde(default, rename = "systemTheme")]
    system_theme: String,
    #[serde(default)]
    fullscreen: bool,
    #[serde(default, rename = "deviceType")]
    device_type: String,
    /// 窗口宽度（vp 单位）。渲染线程据此换算设备密度 ppp（见 render::attach_window）。
    #[serde(default, rename = "widthVp")]
    width_vp: f32,
}

fn default_scale() -> f32 {
    1.
}

/// NAPI 线程 → 渲染线程的消息。
#[allow(dead_code)]
enum Message {
    /// SurfaceCreated：(OHNativeWindow 指针, 物理宽, 物理高)。
    Attach(usize, u32, u32),
    /// SurfaceChanged：物理宽, 物理高。
    Resize(u32, u32),
    /// SurfaceDestroyed：丢弃 GPU 资源。
    Detach,
    /// VSync 回调：渲一帧。
    Frame,
    /// 前台/后台切换。
    Active(bool),
    /// 输入事件（bridge.cpp 的 JSON，kinds: touch/pointer/key/axis/blur/hover_leave）。
    Input(input::Input),
    /// ArkTS open(name, data)：打开方式（系统分享进来的文件）。
    Open(String, Vec<u8>),
    /// ArkTS close()：关窗保存确认（铁律）。
    Close,
    /// 定时唤醒（预留）。
    Wake(Duration),
}

static SEND: OnceLock<mpsc::Sender<Message>> = OnceLock::new();
fn send(message: Message) {
    if let Some(tx) = SEND.get() {
        let _ = tx.send(message);
    }
}

/// 当前 egui Context（渲染线程与逻辑共享；任务 #4 的 IME/i18n 接线可能需要）。
#[allow(dead_code)]
static EGUI_CTX: OnceLock<egui::Context> = OnceLock::new();

/// 待提交给 egui 的输入事件队列：NAPI 线程（ac_input）写入，渲染线程 drain 后喂 run_ui。
/// egui 每帧输入由 `run_ui(RawInput, …)` 显式传入，不能用 `ctx.input_mut` 原地改，
/// 所以这里用线程安全的共享队列在中转。
static PENDING_EVENTS: OnceLock<Mutex<Vec<egui::Event>>> = OnceLock::new();

/// 把一条输入事件入队（供 NAPI 线程调用）。
pub fn push_events(evs: Vec<egui::Event>) {
    let q = PENDING_EVENTS.get_or_init(|| Mutex::new(Vec::new()));
    if let Ok(mut g) = q.lock() {
        g.extend(evs);
    }
}

/// 取走所有待提交事件（渲染线程在每帧 render 前调用）。
pub fn drain_events() -> Vec<egui::Event> {
    if let Some(q) = PENDING_EVENTS.get() {
        if let Ok(mut g) = q.lock() {
            std::mem::take(&mut *g)
        } else {
            Vec::new()
        }
    } else {
        Vec::new()
    }
}

// ===================== request-reply 注册表（文件选择 / 剪贴板，任务 #4） =====================

/// 等回包的请求槽：notify_arkts(id>0, …) 登记，ac_reply(id, …) 解析后唤醒等待方。
static PENDING_REPLIES: OnceLock<Mutex<std::collections::HashMap<u64, Sender<ReplyResult>>>> = OnceLock::new();
/// 递增请求 id（从 1 起；0 保留给 fire-and-forget 通知）。
static REPLY_SEQ: OnceLock<std::sync::atomic::AtomicU64> = OnceLock::new();

/// 一次回包的结果：ok + 文本载荷（文件路径 / 剪贴板文本）。
type ReplyResult = (bool, String);

fn pending_slot() -> &'static Mutex<std::collections::HashMap<u64, Sender<ReplyResult>>> {
    PENDING_REPLIES.get_or_init(|| Mutex::new(std::collections::HashMap::new()))
}

fn reply_seq() -> &'static std::sync::atomic::AtomicU64 {
    REPLY_SEQ.get_or_init(|| std::sync::atomic::AtomicU64::new(0))
}

/// 登记一个回包槽并返回 (id, receiver)。渲染线程随后阻塞 recv 等 ArkTS 回包。
fn register_reply() -> (u64, mpsc::Receiver<ReplyResult>) {
    let id = reply_seq().fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
    let (tx, rx) = mpsc::channel();
    if let Ok(mut g) = pending_slot().lock() {
        g.insert(id, tx);
    }
    (id, rx)
}

fn ensure_glog() {
    #[cfg(target_env = "ohos")]
    glog::install();
}

/// ArkTS init(config, callback)：建立渲染线程、egui Context、wgpu surface。
///
/// # Safety
/// `config_ptr`/`config_len` 指向 ArkTS 传入的 UTF-8 JSON；`notify` 是 C++ 侧
/// （bridge.cpp NotifyRust）提供的线程安全函数指针，由调用方保证有效。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ac_init(config_ptr: *const u8, config_len: usize, notify: Notify) -> bool {
    ensure_glog();
    // SAFETY: config_ptr/config_len 由 ArkTS 保证指向可读的 UTF-8 JSON 缓冲区。
    let config_bytes = unsafe { std::slice::from_raw_parts(config_ptr, config_len) };
    let config_str = match std::str::from_utf8(config_bytes) {
        Ok(s) => s,
        Err(e) => {
            log::error!("notecraft config not utf8: {e}");
            return false;
        }
    };
    let config: Config = match serde_json::from_str(config_str) {
        Ok(c) => c,
        Err(e) => {
            log::error!("notecraft config parse: {e}");
            return false;
        }
    };

    // ===================== 数据路径与语言接线（任务 #4） =====================
    // 全部在 spawn 渲染线程**之前**完成：上游 default_notebooks_dir()/Settings::default_location()
    // 与 craft-i18n system_lang() 都在调用时读 env，spawn 前 set_var 即生效。

    // 系统语言自适应：把 ArkTS 传入的系统 locale（如 zh-Hans-CN）暴露给 sys-locale shim
    // （同进程 env var）。craft-i18n 的 system_lang() 在 unix 非 apple/android 分支（OHOS 命中）
    // 直接读 LANGUAGE→LC_ALL→LC_MESSAGES→LANG（craft-libs crates/i18n/src/lib.rs:626-635），
    // 所以同时写 LANG，让「跟随系统」解析到系统语言。空则不覆盖。
    let system_locale = config.system_locale.trim().to_string();
    if !system_locale.is_empty() {
        // SAFETY: 在渲染线程启动前的单线程 init 阶段设置一次，之后只读；无并发写入者。
        unsafe {
            std::env::set_var("CRAFT_SYSTEM_LOCALE", system_locale.clone());
            std::env::set_var("LANG", system_locale);
        }
    }

    // 笔记本根目录与设置文件：都落在应用沙箱内（documents = filesDir/Documents，ArkTS 已建）。
    let notebooks = {
        let base = if config.documents.trim().is_empty() {
            std::path::PathBuf::from(&config.files)
        } else {
            std::path::PathBuf::from(config.documents.trim())
        };
        base.join("NoteCraft")
    };
    let settings_path = std::path::PathBuf::from(config.files.trim()).join("settings.toml");
    for dir in [&notebooks, &settings_path.parent().unwrap_or(std::path::Path::new(".")).to_path_buf()] {
        if let Err(e) = std::fs::create_dir_all(&dir) {
            log::warn!("notecraft cannot create {}: {e}", dir.display());
        }
    }
    // SAFETY: 同上，spawn 前单线程设置；上游在调用时 env::var_os 读取。
    unsafe {
        std::env::set_var("NOTECRAFT_NOTEBOOKS", notebooks.display().to_string());
        std::env::set_var("NOTECRAFT_SETTINGS", settings_path.display().to_string());
    }
    log::info!(
        "notecraft data paths: notebooks={} settings={}",
        notebooks.display(),
        settings_path.display()
    );

    // ===================== 宿主缝安装（任务 #4） =====================
    // 文件对话框：rfd shim 的 picker hook → request-reply 通知 ArkTS（DocumentViewPicker）。
    // 剪贴板：文本走 ArkTS pasteboard（读=阻塞 request-reply，写=fire-and-forget）。
    install_picker_hook();
    install_clipboard_hook();

    let (tx, rx) = mpsc::channel::<Message>();
    let _ = SEND.set(tx);
    // 存下 C++ 传入的线程安全通知回调（渲染线程通知 ArkTS 时回调它）。
    let _ = NOTIFY.set(notify);

    let ctx = egui::Context::default();
    let _ = EGUI_CTX.set(ctx.clone());

    log::info!(
        "notecraft native initialized (lang={}, theme={}, width_vp={})",
        config.language,
        config.system_theme,
        config.width_vp
    );

    // 启动渲染线程（在 OHOS 上 wgpu 的 gles 后端需要独立线程跑事件循环）。
    // config 整体移入闭包（数据路径接线需要 files/documents 字段），
    // 所以初始化日志必须先于 spawn。
    std::thread::spawn(move || {
        render::run(rx, ctx, config);
    });

    true
}

/// 文件对话框宿主缝（清单 §41：rfd 无 OHOS 后端）：注册 rfd shim 的 picker hook。
/// hook 在渲染线程被调用（pick_file/save_file 等），阻塞等待 ArkTS 回包；
/// C++ bridge.cpp 在回调失败/取消时自动 ac_reply(id, false, …)，不会永久挂起。
fn install_picker_hook() {
    rfd::set_picker_hook(|request| {
        let kind = match request.kind {
            rfd::PickKind::OpenFile => "open",
            rfd::PickKind::OpenFiles => "open",
            rfd::PickKind::OpenFolder => "folder",
            rfd::PickKind::SaveFile => "save",
        };
        let (id, rx) = register_reply();
        log::info!("notecraft picker {kind} request id={id} title={:?}", request.title);
        // text 载荷：标题 + 建议文件名（ArkTS 侧 downloadSave 用 text 作建议文件名）。
        let text = if request.file_name.is_empty() { request.title.clone() } else { request.file_name.clone() };
        notify_arkts(id, kind, &text, &[]);
        match rx.recv_timeout(std::time::Duration::from_secs(300)) {
            Ok((true, path)) => {
                log::info!("notecraft picker {kind} picked: {path}");
                Some(std::path::PathBuf::from(path))
            }
            Ok((false, reason)) => {
                log::info!("notecraft picker {kind} cancelled: {reason}");
                None
            }
            Err(e) => {
                // 超时/通道断开：按「用户取消」处理，不崩溃。
                log::warn!("notecraft picker {kind} reply lost: {e}");
                None
            }
        }
    });
}

/// 剪贴板宿主缝：实现上游 `clipboard::Board`，文本经 ArkTS pasteboard。
/// 读 = 阻塞 request-reply（'clipboard_get'，id>0）；写 = fire-and-forget（'clipboard_set'，id=0）。
/// 图片/HTML v1 报告不可用（pasteboard 图片链路未接）。
fn install_clipboard_hook() {
    struct OhosBoard;
    impl notecraft_ui_egui::clipboard::Board for OhosBoard {
        fn text(&mut self) -> Option<String> {
            let (id, rx) = register_reply();
            notify_arkts(id, "clipboard_get", "", &[]);
            match rx.recv_timeout(std::time::Duration::from_secs(30)) {
                // 空串 = 剪贴板无文本（pasteboard 无 READ_PASTEBOARD 权限时也返回空串，
                // twindesk ClipSync 真机验证），与「无文本」同语义。
                Ok((true, text)) if !text.is_empty() => Some(text),
                Ok(_) => None,
                Err(e) => {
                    log::warn!("notecraft clipboard read lost: {e}");
                    None
                }
            }
        }
        fn html(&mut self) -> Option<String> {
            None
        }
        fn picture(&mut self) -> Option<notecraft_ui_egui::clipboard::Picture> {
            None
        }
        fn has_picture(&mut self) -> bool {
            false
        }
        fn set_text(&mut self, text: &str) -> Result<(), String> {
            // fire-and-forget（id=0）：ArkTS 从 request.text 取内容，无需回包。
            notify_arkts(0, "clipboard_set", text, &[]);
            Ok(())
        }
        fn set_html(&mut self, _html: &str, text: &str) -> Result<(), String> {
            self.set_text(text)
        }
    }
    // construct_app 经 clipboard_factory() 取用（OhosBoard 无状态，工厂每次新建实例）。
    let _ = CLIPBOARD_FACTORY.set(|| Box::new(OhosBoard) as Box<dyn notecraft_ui_egui::clipboard::Board>);
}

/// 任务 #4 的剪贴板板工厂（construct_app 优先取用；未装则回退上游 clipboard::open()/Unavailable）。
static CLIPBOARD_FACTORY: OnceLock<fn() -> Box<dyn notecraft_ui_egui::clipboard::Board>> = OnceLock::new();

/// 取剪贴板板工厂（render::construct_app 调用；child module 可访问父模块私有项）。
pub(crate) fn clipboard_factory() -> Option<fn() -> Box<dyn notecraft_ui_egui::clipboard::Board>> {
    CLIPBOARD_FACTORY.get().copied()
}

/// ArkTS input(json)：把输入事件 JSON 投递给渲染线程。
///
/// # Safety
/// `ptr`/`len` 指向调用方可读的 UTF-8 JSON。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ac_input(ptr: *const u8, len: usize) {
    // SAFETY: ptr/len 由调用方保证指向可读 UTF-8 JSON。
    let bytes = unsafe { std::slice::from_raw_parts(ptr, len) };
    let Ok(s) = std::str::from_utf8(bytes) else {
        // 不再静默丢弃：UTF-8 解码失败必须留痕（任务 #4 诊断要求）。
        log::error!("notecraft input not utf8 ({} bytes)", len);
        return;
    };
    match serde_json::from_str::<input::Input>(s) {
        Ok(parsed) => send(Message::Input(parsed)),
        Err(e) => {
            // 解析失败 = ArkTS 发了本适配层不认识的 kind/字段；打印前 120 字符便于定位。
            let head: String = s.chars().take(120).collect();
            log::error!("notecraft input parse: {e}; head={head:?}");
        }
    }
}

/// ArkTS active(active)：前台/后台切换。
#[unsafe(no_mangle)]
pub extern "C" fn ac_active(active: bool) {
    send(Message::Active(active));
}

/// C++ bridge.cpp 在 SurfaceCreated 时调用：拿到 OHNativeWindow 指针 + 初始宽高，
/// 让渲染线程建立 wgpu surface / device / egui 渲染器。
#[unsafe(no_mangle)]
pub extern "C" fn ac_attach(window: usize, width: u32, height: u32) {
    send(Message::Attach(window, width, height));
}

/// C++ bridge.cpp 在 SurfaceChanged 时调用：窗口尺寸变化，重配 surface。
#[unsafe(no_mangle)]
pub extern "C" fn ac_resize(width: u32, height: u32) {
    send(Message::Resize(width, height));
}

/// C++ bridge.cpp 在 SurfaceDestroyed 时调用：丢弃 GPU 资源。
#[unsafe(no_mangle)]
pub extern "C" fn ac_detach() {
    send(Message::Detach);
}

/// C++ bridge.cpp 在 VSync 回调里调用：驱动一帧渲染。
#[unsafe(no_mangle)]
pub extern "C" fn ac_frame() {
    send(Message::Frame);
}

/// ArkTS close()：请求关闭窗口（带未保存确认）。
#[unsafe(no_mangle)]
pub extern "C" fn ac_close() {
    send(Message::Close);
}

/// ArkTS reply(id, ok, text, data, len)：回传文件选择/保存结果。
///
/// # Safety
/// 指针由调用方保证有效。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ac_reply(
    id: u64,
    ok: bool,
    text: *const u8,
    text_len: usize,
    data: *const u8,
    data_len: usize,
) {
    // SAFETY: 非空指针由调用方保证指向可读缓冲区，len 与其一致。
    let text_bytes = if text.is_null() {
        &[]
    } else {
        unsafe { std::slice::from_raw_parts(text, text_len) }
    };
    let data_bytes = if data.is_null() || data_len == 0 {
        &[]
    } else {
        unsafe { std::slice::from_raw_parts(data, data_len) }
    };
    let payload = std::str::from_utf8(text_bytes).unwrap_or("").to_string();
    log::info!(
        "notecraft reply id={id} ok={ok} text_len={} data_len={} payload={payload:?}",
        text_bytes.len(),
        data_bytes.len()
    );
    // 解析等待中的回包槽（register_reply 登记）：唤醒阻塞的 picker hook / 剪贴板读取。
    // C++ bridge.cpp 在回调失败/取消时也会走这里（ok=false），保证渲染线程不会永久挂起。
    let sender = pending_slot().lock().ok().and_then(|mut g| g.remove(&id));
    match sender {
        Some(tx) => {
            let _ = tx.send((ok, payload));
        }
        None => {
            // 没有对应请求（重复回包 / id=0 的 fire-and-forget）：忽略。
            log::warn!("notecraft reply id={id} has no pending request");
        }
    }
}

/// ArkTS open(name, data, len)：在内存里打开一个文档（系统「打开方式」分享进来）。
///
/// # Safety
/// 指针由调用方保证有效。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ac_open(name: *const u8, name_len: usize, data: *const u8, data_len: usize) {
    // SAFETY: name/data 由调用方保证指向可读缓冲区，len 与其一致。
    let name_bytes = unsafe { std::slice::from_raw_parts(name, name_len) };
    let data_bytes = if data.is_null() || data_len == 0 {
        &[]
    } else {
        unsafe { std::slice::from_raw_parts(data, data_len) }
    };
    if let Ok(name_str) = std::str::from_utf8(name_bytes) {
        send(Message::Open(name_str.to_string(), data_bytes.to_vec()));
    }
}

/// C++ bridge.cpp 通过 ac_init 传入的线程安全通知回调类型：Rust → ArkTS（id, kind, data）。
/// 函数指针本身 Send + Sync，可在渲染线程安全调用。
pub type Notify = extern "C" fn(id: u64, kind: *const u8, kind_len: usize, data: *const u8, data_len: usize);

/// ac_init 时存入的通知回调（C++ 侧经 napi threadsafe 队列切到 ArkTS 线程）。
static NOTIFY: OnceLock<Notify> = OnceLock::new();

/// 从渲染线程通知 ArkTS。
///
/// **JSON 契约（任务 #4 修复）**：bridge.cpp 的 NotifyRust 把 Rust 传入的字符串
/// **原样**作为 message 交给 ArkTS `JSON.parse`（bridge.cpp:103-107、CallJS:88），
/// 所以这里必须构造完整 JSON `{"kind":...,"text":...}`——旧实现传裸 kind 字符串
/// （如 "close"）会让 ArkTS JSON.parse 抛异常、通知静默丢失（id=0 无自动回包）。
///
/// 走 C++ 提供的线程安全回调（NotifyRust → napi_call_threadsafe_function），
/// 由 C++ 在 ArkTS 线程上回调 receive(id, json, data)。data 为空时传 null。
///
/// `id > 0` 时本函数**不等待**回包：回包由 ArkTS 经 ac_reply(id, …) 异步送达，
/// 等待方（picker hook / 剪贴板读取）自己 recv。
pub fn notify_arkts(id: u64, kind: &str, text: &str, data: &[u8]) {
    let Some(notify) = NOTIFY.get() else {
        log::warn!("notecraft notify before ac_init; drop kind={kind:?}");
        return;
    };
    // 完整 JSON：{"kind":"<kind>","text":"<text>"}（两值均转义）。
    let json = format!("{{\"kind\":{},\"text\":{}}}", json_escape(kind), json_escape(text));
    let kind_bytes = json.as_bytes();
    let kind_ptr = if kind_bytes.is_empty() { std::ptr::null() } else { kind_bytes.as_ptr() };
    let data_ptr = if data.is_empty() { std::ptr::null() } else { data.as_ptr() };
    // notify 是 C++ 提供的安全 ABI（extern "C" fn）线程安全回调；kind/data 为栈上切片，调用期间有效。
    notify(id, kind_ptr, kind_bytes.len(), data_ptr, data.len());
}

/// JSON 字符串转义（值用）：引号/反斜杠/控制字符。路径与剪贴板文本都走这里。
fn json_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}