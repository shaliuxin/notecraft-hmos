//! 渲染循环：OHOS NativeWindow(XComponent EGL surface) + wgpu(gles) + egui-wgpu 自绘。
//!
//! NoteCraft 的 `NoteCraftApp`（crates/ui-egui/src/app.rs:2060）不硬依赖 eframe：
//! `NoteCraftApp::new(session)` 只要一个 `notecraft_engine::Session`，`show(&mut self,
//! &mut Ui)`（app.rs:19568）每帧从 `ui.ctx()` 取上下文。因此本适配层采用 headless 模式：
//! 独立 egui::Context + egui-wgpu 的 Renderer，每帧：
//!   1. 从 OHOS NativeWindow（XComponent 的 EGLNativeWindowType）构造 wgpu Surface；
//!   2. 把累积的输入事件喂给 `ctx.run_ui(RawInput, |ui| app.show(ui))`；
//!   3. `ctx.tessellate` 出 paint jobs，`egui_wgpu::Renderer` 上传纹理/顶点并渲染；
//!   4. `queue.submit` + `queue.present` 把画面交换到 XComponent。
//!
//! 与 anicraft 鸿蒙移植的 render.rs 同构（wgpu 30 API 要点一致）：
//! - `Instance::new(InstanceDescriptor::new_without_display_handle() …)`；
//! - `create_surface_unsafe(SurfaceTargetUnsafe::RawHandle { Ohos display, OhosNdk window })`；
//! - `request_adapter` / `request_device` 返回 Future，用 `pollster::block_on` 驱动；
//! - `request_device(&desc)` 只收一个参数；
//! - `get_current_texture() -> CurrentSurfaceTexture`（枚举，非 Result）；
//! - `present` 在 `Queue` 上：`queue.present(surface_texture)`；
//! - `Renderer::render(&mut RenderPass<'static>, &[ClippedPrimitive], &ScreenDescriptor)`。
//!
//! 关窗保存确认（铁律，清单第 1 项）：ArkTS 在 windowWillClose 无条件调 native.close()
//! 拦截（EntryAbility.ets）；本循环收到 Message::Close 后**不反向推断**，而是向下一帧的
//! `raw_input.viewports[ROOT].events` 注入 `ViewportEvent::Close`，引擎在 `show()` 内自己
//! 走 `before_close()`（app.rs:2997，save_now 写页）再决策：发 `CancelClose`（app.rs:19957，
//! 脏/冲突）= 保留窗口；未发 = 引擎已保存、允许关闭 → notify("close") → ArkTS terminateSelf。
//! 宿主只**观察**引擎决策（帧后扫 `full_output.viewport_output[ROOT].commands`），
//! 三段诊断日志（铁律第 8 项）：[1/3] 拦截、[2/3] 引擎决策、[3/3] 最终动作。
//!
//! 键盘显隐（Android shell 金标准，android/src/activity.rs）：每帧 `keyboard_caret_rect()`
//! → 手动注入 `full_output.platform_output.ime`（页面编辑器自读键不走 TextEdit，引擎不设 ime）
//! → `Tracker::frame(wanted, focus, keyboard_navigation)` → Show/Hide/Restart →
//! notify("ime", show/hide) → ArkTS setImeKeyboard。IME 事件经上游 `softkeyboard::Decoder`
//! 解码（input.rs translate），composing 状态跨帧保持。

use crate::input;
use notecraft_ui_egui::NoteCraftApp;
use std::ptr::NonNull;
use std::sync::mpsc::{Receiver, TryRecvError};
use std::time::Duration;

use wgpu::{Color, Device, Instance, Queue, Surface, SurfaceConfiguration, TextureFormat, TextureUsages};

// C++ bridge.cpp 提供的 vsync 泵：请求下一帧。C++ 侧 ac_request_vsync() 用
// OH_NativeVSync_RequestFrame 排程，vsync 触发后回调 Vsync → ac_frame() →
// Rust 收到 Message::Frame → render_one。渲染循环靠「渲完一帧再请求下一帧」持续运转。
// framePending 去重，重复调用安全。
unsafe extern "C" {
    fn ac_request_vsync();
}

/// 请求下一帧（调用前请确认 gpu 已 attach 且 active）。
fn request_frame() {
    unsafe { ac_request_vsync() };
}

/// 一整套 GPU 资源（attach 成功后整体替换，detach 时整体丢弃）。
struct Gpu {
    surface: Surface<'static>,
    device: Device,
    queue: Queue,
    config: SurfaceConfiguration,
    /// 保持 adapter 存活（surface/device 存活期内）。本身不被读取。
    #[allow(dead_code)]
    adapter: wgpu::Adapter,
    renderer: egui_wgpu::Renderer,
    /// 设备密度 = 物理像素 / vp（logical points）。用于把 egui 的逻辑布局放大到
    /// 高 DPI 屏，否则文字/控件按 1.0 渲染会极小。
    ppp: f32,
}

/// 从 OHOS NativeWindow 指针建立 wgpu surface / adapter / device / egui 渲染器。
///
/// `window` 是 ArkTS 通过 `OH_NativeXComponent` 的 `OnSurfaceCreated` 回调拿到的
/// `OHNativeWindow`（`EGLNativeWindowType`，即 `*mut c_void`），由 ArkTS 保证生命周期。
///
/// `width_vp` 是 ArkTS 上报的窗口宽度（vp 单位，逻辑点）。物理像素 = vp × densityDpi/160，
/// 故设备密度 ppp = 物理宽 / vp 宽。它作为 egui 的 `native_pixels_per_point`，决定 UI 逻辑
/// 尺寸与物理像素的缩放关系。缺省（未上报）时回退 1.0（不缩放）。
fn attach_window(
    instance: &Instance,
    window: usize,
    width: u32,
    height: u32,
    width_vp: f32,
) -> Result<Gpu, String> {
    // 设备密度 = 物理像素 / vp。夹到合理区间，防止 ArkTS 上报异常值导致 UI 忽大忽小。
    let ppp = if width_vp > 1.0 {
        (width as f32 / width_vp).clamp(1.0, 6.0)
    } else {
        1.0
    };
    log::info!("notecraft dpi ppp={ppp} (width_px={width}, width_vp={width_vp})");
    // 1) 用 raw-window-handle 的 OHOS NDK 变体构造 surface 目标。
    //    wgpu-hal(gles/egl.rs) 已为 `Rwh::OhosNdk` 打通 EGL window surface 路径。
    let win_ptr = window as *mut std::ffi::c_void;
    let non_null = NonNull::new(win_ptr).ok_or_else(|| "null OHNativeWindow pointer".to_string())?;
    let target = wgpu::SurfaceTargetUnsafe::RawHandle {
        raw_display_handle: Some(raw_window_handle::RawDisplayHandle::Ohos(
            raw_window_handle::OhosDisplayHandle::new(),
        )),
        raw_window_handle: raw_window_handle::RawWindowHandle::OhosNdk(
            raw_window_handle::OhosNdkWindowHandle::new(non_null),
        ),
    };
    // SAFETY: target 是有效的 OHOS NativeWindow + display handle，生命周期由 ArkTS 保证；
    //        本 surface 存活期不会超过 XComponent。
    let surface = unsafe { instance.create_surface_unsafe(target) }
        .map_err(|e| format!("create_surface_unsafe failed: {e:?}"))?;
    log::info!("notecraft surface created");

    // 2) 选 adapter（compatible_surface 约束为刚建的 surface，gles 后端）。
    let options = wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        force_fallback_adapter: false,
        compatible_surface: Some(&surface),
        apply_limit_buckets: false,
    };
    let adapter = pollster::block_on(instance.request_adapter(&options))
        .map_err(|e| format!("request_adapter failed: {e:?}"))?;
    let info = adapter.get_info();
    log::info!("notecraft adapter backend={:?} type={:?}", info.backend, info.device_type);

    // 3) 建 device / queue（wgpu 30 只收一个 desc 参数）。
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        label: Some("notecraft"),
        ..Default::default()
    }))
    .map_err(|e| format!("request_device failed: {e:?}"))?;
    log::info!("notecraft device/queue ready");

    // 4) surface 配置：取 GLES 支持的第一个格式（egui 偏 gamma framebuffer，Bgra8/Rgba8 均可）。
    let caps = surface.get_capabilities(&adapter);
    let format = caps
        .formats
        .first()
        .copied()
        .unwrap_or(TextureFormat::Bgra8Unorm);
    let config = SurfaceConfiguration {
        usage: TextureUsages::RENDER_ATTACHMENT,
        format,
        color_space: wgpu::SurfaceColorSpace::Auto,
        width: width.max(1),
        height: height.max(1),
        present_mode: wgpu::PresentMode::AutoVsync,
        desired_maximum_frame_latency: 2,
        alpha_mode: caps
            .alpha_modes
            .first()
            .copied()
            .unwrap_or(wgpu::CompositeAlphaMode::Auto),
        view_formats: vec![],
    };
    surface.configure(&device, &config);
    log::info!(
        "notecraft surface configured {}x{} format={:?}",
        config.width,
        config.height,
        format
    );

    // 5) egui-wgpu 渲染器。
    let renderer = egui_wgpu::Renderer::new(&device, format, egui_wgpu::RendererOptions::default());

    Ok(Gpu {
        surface,
        device,
        queue,
        config,
        adapter,
        renderer,
        ppp,
    })
}

/// headless 构造真实的 NoteCraftApp：Session（笔记本根目录 + 设置）→ 剪贴板 → App。
///
/// 与 apps/notecraft/src/main.rs 的构造序列同构，去掉桌面专属步骤（viewport/icon/eframe）：
/// - 笔记本根目录：`notecraft_store::settings::default_notebooks_dir()`（ac_init 已注入
///   NOTECRAFT_NOTEBOOKS env = documents+"/NoteCraft"，spawn 前 set_var 生效）。
/// - 剪贴板（任务 #4）：优先取 `crate::clipboard_factory()`（ac_init 经
///   install_clipboard_hook 装入的 ArkTS pasteboard 板工厂）；未装则回退
///   `clipboard::open()`（OHOS 上经 arboard shim 恒失败）→ 上游 `clipboard::Unavailable`
///   （复制/粘贴报告不可用，不崩溃）。
/// - welcome notebook setup：见 `crate::welcome_notebook`——运行时生成最小合法 payload 并经
///   上游 `notecraft_setup::install_edition` 安装（修复首用向导默认路径死锁；不捆绑 73MB DemoNotebook）。
fn construct_app(config: &crate::Config) -> Option<NoteCraftApp> {
    let clipboard: Box<dyn notecraft_ui_egui::clipboard::Board> = match crate::clipboard_factory() {
        Some(factory) => {
            log::info!("notecraft clipboard: ArkTS pasteboard seam");
            factory()
        }
        None => match notecraft_ui_egui::clipboard::open() {
            Ok(board) => board,
            Err(e) => {
                log::warn!("notecraft clipboard unavailable this session: {e}");
                Box::new(notecraft_ui_egui::clipboard::Unavailable)
            }
        },
    };
    let root = notecraft_store::settings::default_notebooks_dir();
    let session = match notecraft_engine::Session::new(&root, notecraft_store::Settings::default_location()) {
        Ok(s) => {
            log::info!("notecraft session open ({} tree nodes): {}", s.tree().len(), root.display());
            s
        }
        Err(e) => {
            // 回退到临时目录沙箱，保证应用能起来；真实数据路径在任务 #4 用 config.files 接线。
            log::error!("cannot open notebooks folder {}: {e}", root.display());
            let fallback = std::env::temp_dir().join("NoteCraftNotebooks");
            match notecraft_engine::Session::new(&fallback, notecraft_store::Settings::default_location()) {
                Ok(s) => {
                    log::warn!("notecraft session fallback to {}", fallback.display());
                    s
                }
                Err(e2) => {
                    log::error!("cannot open fallback notebooks folder {}: {e2}", fallback.display());
                    crate::notify_arkts(0, "error", &format!("cannot open the notebooks folder: {e2}"), &[]);
                    return None;
                }
            }
        }
    };
    let mut app = NoteCraftApp::new(session)
        .with_welcome_notebook_setup(|notebooks_root, format, expected_manifest| crate::welcome_notebook::install(notebooks_root, format, expected_manifest))
        .with_clipboard(clipboard);
    // 启动告警（剪贴板不可用等）：headless 无 alert 弹窗通道，先记日志；任务 #4 接 ArkTS toast。
    let _ = &mut app;
    Some(app)
}

/// 渲染线程主循环。rx 收 ArkTS 投递的消息，ctx 是共享 egui Context，
/// config 来自 ArkTS（widthVp 用于换算设备密度 ppp，见 attach_window）。
pub fn run(
    rx: Receiver<crate::Message>,
    ctx: egui::Context,
    config: crate::Config,
) {
    log::info!("notecraft render thread starting (width_vp={})", config.width_vp);

    // wgpu 实例：OHOS 用 gles（EGL）后端。
    let instance = Instance::new(wgpu::InstanceDescriptor {
        backends: wgpu::Backends::GL,
        ..wgpu::InstanceDescriptor::new_without_display_handle()
    });

    let mut gpu: Option<Gpu> = None;
    // 真实编辑器：headless 构造一次，之后每帧驱动 NoteCraftApp::show。
    let mut app = construct_app(&config);
    if app.is_some() {
        log::info!("notecraft editor NoteCraftApp constructed");
    }

    // ===================== 任务 #4 宿主状态 =====================
    // IME 解码器（上游 softkeyboard::Decoder，Android shell 同款）：composing 状态跨帧保持。
    let mut ime_decoder = notecraft_ui_egui::softkeyboard::Decoder::default();
    // 键盘显隐追踪器（上游 softkeyboard::Tracker）：Show/Hide/Restart 决策。
    let mut ime_tracker = notecraft_ui_egui::softkeyboard::Tracker::default();
    // 关窗检查：Message::Close 置位，下一帧注入 ViewportEvent::Close 后由引擎决策（铁律第 1 项）。
    let mut close_pending = false;
    // 首帧已 present：只发一次 first_frame 通知（ArkTS revealEditor 撤启动页）。
    let mut first_frame_done = false;
    // 系统主题宿主状态（初始值来自 config.system_theme；运行时由 Input::SystemTheme 更新）。
    // egui 0.37：每帧注入 raw_input.system_theme，Options::begin_pass 消费（memory/mod.rs:360），
    // 引擎 ThemePreference::System（NoteCraft 默认）据此解析实际明暗。不接线则恒按
    // fallback_theme（默认 Dark）渲染，系统切浅色不生效。
    let mut system_theme = match config.system_theme.trim() {
        "dark" => Some(egui::Theme::Dark),
        "light" => Some(egui::Theme::Light),
        _ => None,
    };
    log::info!("notecraft system theme initial: {system_theme:?}");

    loop {
        match rx.try_recv() {
            Ok(crate::Message::Attach(window, width, height)) => {
                log::info!("notecraft attach window={window} {width}x{height}");
                match attach_window(&instance, window, width, height, config.width_vp) {
                    Ok(g) => {
                        gpu = Some(g);
                        // 启动 vsync 泵：排第一帧，之后每帧结束再请求下一帧。
                        request_frame();
                    }
                    Err(e) => log::error!("notecraft attach failed: {e}"),
                }
            }
            Ok(crate::Message::Resize(width, height)) => {
                if let Some(g) = gpu.as_mut() {
                    g.config.width = width.max(1);
                    g.config.height = height.max(1);
                    g.surface.configure(&g.device, &g.config);
                    log::info!("notecraft resize {width}x{height}");
                }
                request_frame();
            }
            Ok(crate::Message::Detach) => {
                gpu = None;
                log::info!("notecraft detach");
            }
            Ok(crate::Message::Frame) => {
                if let Some(g) = gpu.as_mut() {
                    if let Some(a) = app.as_mut() {
                        render_one(
                            &ctx,
                            g,
                            a,
                            &mut ime_tracker,
                            &mut close_pending,
                            &mut first_frame_done,
                            system_theme,
                        );
                    }
                    // 渲完一帧请求下一帧，形成持续的 vsync 驱动循环。
                    request_frame();
                }
            }
            Ok(crate::Message::Active(active)) => {
                log::info!("notecraft active={active}");
                if active {
                    request_frame();
                }
            }
            Ok(crate::Message::Input(input)) => {
                // 系统主题运行时切换（EntryAbility onConfigurationUpdate）：更新宿主状态，
                // 下一帧经 raw_input.system_theme 注入 egui。
                if let crate::input::Input::SystemTheme { text } = &input {
                    system_theme = match text.as_str() {
                        "dark" => Some(egui::Theme::Dark),
                        "light" => Some(egui::Theme::Light),
                        _ => system_theme,
                    };
                    log::info!("notecraft system theme -> {text:?} (state={system_theme:?})");
                }
                // 触摸/指针按压状态喂 Tracker（Android shell 金标准：按下=Restart 键盘，
                // 抬起=settle 几帧，避免一次点击触发多次键盘重启）。
                match &input {
                    crate::input::Input::Touch { points } => {
                        if points.iter().any(|p| p.pressed) {
                            let _ = ime_tracker.pressed();
                        } else {
                            ime_tracker.lifted();
                        }
                    }
                    crate::input::Input::Pointer { action, .. } => match action {
                        0 => {
                            let _ = ime_tracker.pressed();
                        }
                        1 => ime_tracker.lifted(),
                        _ => {}
                    },
                    _ => {}
                }
                // 翻译成 egui 事件，累积进共享队列，下一帧 render 时喂给 run_ui。
                // ArkTS 坐标是物理像素，egui 要逻辑点 → scale 用设备密度 ppp（未 attach 时回退 1.0）。
                let scale = gpu.as_ref().map(|g| g.ppp.max(1.0)).unwrap_or(1.0);
                let evs = input::translate(&input, scale, &mut ime_decoder);
                if !evs.is_empty() {
                    crate::push_events(evs);
                }
            }
            Ok(crate::Message::Open(name, data)) => {
                // 系统「打开方式」分享进来的文件（v1）：存到沙箱 .inbox（与 ArkTS
                // pickDocument 同目录），引擎导入链路未接（记录为已知限制）。
                log::info!("notecraft open {name} ({} bytes)", data.len());
                let inbox = std::path::PathBuf::from(config.files.trim()).join(".inbox");
                if let Err(e) = std::fs::create_dir_all(&inbox) {
                    log::error!("notecraft cannot create .inbox {}: {e}", inbox.display());
                } else {
                    let stamp = std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .map(|d| d.as_millis())
                        .unwrap_or(0);
                    let dst = inbox.join(format!("{stamp}_{name}"));
                    match std::fs::write(&dst, &data) {
                        Ok(()) => log::info!("notecraft open saved to {}", dst.display()),
                        Err(e) => log::error!("notecraft open write {} failed: {e}", dst.display()),
                    }
                }
            }
            Ok(crate::Message::Close) => {
                // 关窗保存确认（铁律第 1 项）：ArkTS 已拦截（windowWillClose return true）。
                // 宿主不反向推断：置 close_pending + 强制出帧（铁律第 7 项），下一帧把
                // ViewportEvent::Close 注入引擎，由引擎 before_close() 后决策（见 render_one）。
                log::info!("notecraft close[1/3]: intercepted by ArkTS; engine decision pending");
                close_pending = true;
                request_frame();
            }
            Ok(crate::Message::Wake(_)) => {}
            // 空队列（还没下一条消息）继续等；只有发送端断开才退出。
            // SEND 是进程级 static，正常运行期只会是 Empty，不会 Disconnected。
            Err(TryRecvError::Empty) => {}
            Err(TryRecvError::Disconnected) => break,
        }
        // 让出 CPU，避免空转。
        std::thread::sleep(Duration::from_millis(8));
    }
    log::info!("notecraft render thread exiting");
}

/// 渲染一帧：drain 输入 →（关窗注入）→ NoteCraftApp::show →（关窗决策/键盘/链接）→
/// egui-wgpu paint → submit + present →（首帧通知）。
///
/// `ime_tracker` 是跨帧宿主状态（键盘显隐追踪）；`close_pending` 置位时本帧向引擎注入
/// ViewportEvent::Close（铁律第 1 项）；`first_frame_done` 置位后本帧发首帧通知
/// （铁律：启动页撤除时机）。IME 解码器（composing 状态）在 run() 的 Input 分支持有。
#[allow(clippy::too_many_arguments)]
fn render_one(
    ctx: &egui::Context,
    gpu: &mut Gpu,
    app: &mut NoteCraftApp,
    ime_tracker: &mut notecraft_ui_egui::softkeyboard::Tracker,
    close_pending: &mut bool,
    first_frame_done: &mut bool,
    system_theme: Option<egui::Theme>,
) {
    let Gpu {
        surface,
        device,
        queue,
        config,
        renderer,
        adapter: _,
        ppp,
    } = gpu;
    let ppp = ppp.max(1.0);

    // 取当前帧 texture（wgpu 30 返回枚举，非 Result）。
    let surface_texture = match surface.get_current_texture() {
        wgpu::CurrentSurfaceTexture::Success(t) | wgpu::CurrentSurfaceTexture::Suboptimal(t) => t,
        wgpu::CurrentSurfaceTexture::Timeout | wgpu::CurrentSurfaceTexture::Occluded => return,
        wgpu::CurrentSurfaceTexture::Outdated
        | wgpu::CurrentSurfaceTexture::Lost
        | wgpu::CurrentSurfaceTexture::Validation => {
            log::warn!("notecraft surface not ready; skip frame");
            return;
        }
    };
    let view = surface_texture.texture.create_view(&wgpu::TextureViewDescriptor::default());

    // 组装本帧 RawInput：把累积的输入事件喂给 egui（run_ui 需要显式传入）。
    //
    // 关键：egui 的 DPI 走 `viewports[ROOT].native_pixels_per_point`，
    // `pixels_per_point = zoom_factor(默认 1.0) × native_pixels_per_point`。
    // 设成设备密度 ppp，并把 screen_rect 换算成逻辑点（物理 / ppp），
    // egui 用 ppp 放大逻辑布局到物理像素，UI 尺寸就正了（anicraft 同教训）。
    let mut raw_input = egui::RawInput::default();
    raw_input.events = crate::drain_events();
    // 系统主题注入（egui 0.37 正规通道）：Options::begin_pass 每帧从 RawInput 消费
    // system_theme，引擎 ThemePreference::System（NoteCraft 默认）据此解析实际明暗。
    raw_input.system_theme = system_theme;
    raw_input.screen_rect = Some(egui::Rect::from_min_max(
        egui::pos2(0.0, 0.0),
        egui::pos2(config.width as f32 / ppp, config.height as f32 / ppp),
    ));
    if let Some(vi) = raw_input.viewports.get_mut(&egui::ViewportId::ROOT) {
        vi.native_pixels_per_point = Some(ppp);
    }
    // 关窗检查（铁律第 1 项）：向引擎注入 Close 事件。ViewportEvent::Close 单帧有效
    //（events 每帧消费），引擎 show() 内 close_requested() 读到后走 before_close() 决策。
    if *close_pending {
        raw_input
            .viewports
            .entry(egui::ViewportId::ROOT)
            .or_default()
            .events
            .push(egui::ViewportEvent::Close);
    }

    // 键盘导航键判定（android/src/activity.rs）：Enter/Tab/方向键/Home/End/PageUp/PageDown/
    // Backspace/Delete 按下时视为键盘操作，Tracker 允许在 tap settling 期间 Restart。
    // 必须在 run_ui **之前**算（raw_input 随后被移入 run_ui）。
    let keyboard_navigation = raw_input.events.iter().any(|ev| {
        matches!(
            ev,
            egui::Event::Key { pressed: true, key, .. }
                if matches!(
                    key,
                    egui::Key::Enter
                        | egui::Key::Tab
                        | egui::Key::ArrowUp
                        | egui::Key::ArrowDown
                        | egui::Key::ArrowLeft
                        | egui::Key::ArrowRight
                        | egui::Key::Home
                        | egui::Key::End
                        | egui::Key::PageUp
                        | egui::Key::PageDown
                        | egui::Key::Backspace
                        | egui::Key::Delete
                )
        )
    });

    // 跑一遍 egui UI：驱动真实编辑器（笔记本树 / 页面 / 功能区 / 状态栏 / 对话框）。
    // mut：帧后宿主决策要写入 platform_output.ime（键盘显隐注入，见下方键盘块）。
    let mut full_output = ctx.run_ui(raw_input, |ui| app.show(ui));

    // ===================== 帧后宿主决策（任务 #4） =====================
    // 关窗决策（铁律第 1/2/8 项）：只**观察**引擎输出，绝不反向推断。
    // 引擎发 CancelClose（app.rs:19957，before_close 后仍脏/冲突）= 保留窗口；
    // 未发 = 引擎已保存完毕、允许关闭 → notify("close") → ArkTS terminateSelf。
    if *close_pending {
        *close_pending = false;
        let cancelled = full_output
            .viewport_output
            .get(&egui::ViewportId::ROOT)
            .map(|vo| vo.commands.iter().any(|c| matches!(c, egui::ViewportCommand::CancelClose)))
            .unwrap_or(false);
        if cancelled {
            // [2/3] 引擎决策 = CancelClose：未保存/冲突，窗口保留（用户可继续编辑）。
            log::info!("notecraft close[2/3]: engine sent CancelClose (unsaved or conflict); window kept");
            log::info!("notecraft close[3/3]: no action; wait for user");
        } else {
            // [2/3] 引擎未发 CancelClose：before_close() 已写页、无冲突，允许关闭。
            log::info!("notecraft close[2/3]: engine allowed close (saved, no conflict)");
            // [3/3] 通知 ArkTS terminateSelf（不会再次触发 windowWillClose）。
            log::info!("notecraft close[3/3]: notifying ArkTS to terminate");
            crate::notify_arkts(0, "close", "", &[]);
        }
    }

    // 键盘显隐（Android shell 金标准）：页面编辑器自读键不走 TextEdit，引擎不设 ime，
    // 由宿主手动注入 caret rect → Tracker 决策 → notify("ime", show/hide)。
    {
        let caret = app.keyboard_caret_rect();
        if let Some(rect) = caret {
            full_output.platform_output.ime = Some(egui::output::IMEOutput {
                purpose: egui::IMEPurpose::Normal,
                rect,
                cursor_rect: rect,
                should_interrupt_composition: false,
            });
        }
        let wanted = full_output.platform_output.ime.is_some();
        let focus = ctx.memory(|m| m.focused());
        if let Some(request) = ime_tracker.frame(wanted, focus, keyboard_navigation) {
            let text = match request {
                notecraft_ui_egui::softkeyboard::Request::Hide => "hide",
                // Show / Restart：ArkTS setImeKeyboard(true) 幂等（已显示时重复 attach 无害）。
                notecraft_ui_egui::softkeyboard::Request::Show
                | notecraft_ui_egui::softkeyboard::Request::Restart => "show",
            };
            crate::notify_arkts(0, "ime", text, &[]);
        }
    }

    // 外链（OutputCommand::OpenUrl）：转 notify("url")，ArkTS startAbility viewData。
    for cmd in &full_output.platform_output.commands {
        if let egui::OutputCommand::OpenUrl(url) = cmd {
            crate::notify_arkts(0, "url", &url.url, &[]);
        }
    }

    let screen = egui_wgpu::ScreenDescriptor {
        size_in_pixels: [config.width, config.height],
        pixels_per_point: full_output.pixels_per_point,
    };

    // 三角化：egui 由调用方 tessellate（返回 paint jobs = &[ClippedPrimitive]）。
    let paint_jobs = ctx.tessellate(full_output.shapes, full_output.pixels_per_point);

    let mut encoder =
        device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("notecraft-encoder") });

    // 上传/释放纹理。
    for (tex_id, deltas) in &full_output.textures_delta.set {
        for delta in deltas.iter() {
            renderer.update_texture(device, queue, *tex_id, delta);
        }
    }
    for tex_id in &full_output.textures_delta.free {
        renderer.free_texture(tex_id);
    }

    // update_buffers（含 callback prepare，需要 &mut encoder）→ 开始 render pass。
    renderer.update_buffers(device, queue, &mut encoder, &paint_jobs, &screen);
    {
        let mut pass = encoder
            .begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("notecraft-rpass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(Color { r: 0.10, g: 0.10, b: 0.10, a: 1.0 }),
                        store: wgpu::StoreOp::Store,
                    },
                    depth_slice: None,
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            })
            .forget_lifetime();
        renderer.render(&mut pass, &paint_jobs, &screen);
    }

    queue.submit(std::iter::once(encoder.finish()));
    queue.present(surface_texture);

    // 首帧已上屏：发一次 first_frame 通知（ArkTS revealEditor 撤启动页，Index.ets receive）。
    if !*first_frame_done {
        *first_frame_done = true;
        log::info!("notecraft first frame presented");
        crate::notify_arkts(0, "first_frame", "", &[]);
    }
}