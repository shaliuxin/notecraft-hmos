//! ArkTS 输入事件 → egui RawInput 的翻译层。
//!
//! NoteCraft 上游的输入处理读 `ctx.input()`（egui 的 RawInput），因此本适配层的职责是
//! 把 bridge.cpp 上报的触摸/鼠标/键盘/滚轮/失焦事件翻译成 **egui 的 Event**，塞进
//! RawInput，让上游的输入代码原样运行。不重写上游的输入逻辑，只做事件格式转换。
//!
//! 与 anicraft 鸿蒙移植的 input.rs 同构，但有三处按事实修正/扩展：
//! 1. **键动作语义**：bridge.cpp 把 OH SDK 的 `OH_NativeXComponent_KeyAction` 原样透传，
//!    而 SDK 头文件（native_xcomponent_key_event.h:393-395）定义 UNKNOWN=-1、**DOWN=0**、
//!    UP=1。所以按下是 `action == 0`、抬起是 `action == 1`（anicraft 的 input.rs 写反了，
//!    这里按 SDK 事实写对）。
//! 2. **hover_leave**：notecraft 的 bridge.cpp 比 anicraft 多一种输入（鼠标悬停离开），
//!    映射为 `Event::PointerGone`（清掉 egui 的悬停/指针状态）。
//! 3. **IME（中文输入法）**：ArkTS 的自定义编辑框监听器（Index.ets sendIme）发
//!    `{kind:'ime', op, text}`，op ∈ {preedit, commit, delete, enter}。这里**复用上游
//!    `notecraft_ui_egui::softkeyboard::Decoder`**（Android shell 同款解码器：U+001E 分隔
//!    记录、p/c/k 前缀、composing 状态机），把 IME 动作翻成与 Android 键盘记录语义一致的
//!    egui 事件（Preedit/Commit/Text/Key），不另造一套输入法状态机。
//!
//! 坐标是物理像素；egui 需要逻辑坐标，除以 scale（设备密度 ppp，渲染线程传入）。

use serde::Deserialize;

/// bridge.cpp 的输入 JSON（与 entry/src/main/cpp/bridge.cpp 的 Json() 生成精确对齐）。
#[derive(Deserialize, Debug, Clone)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Input {
    /// 触摸点（可能多点）。`pressed`：DOWN/MOVE=true，UP=false（bridge.cpp 生成）。
    Touch { points: Vec<TouchPoint> },
    /// 指针（鼠标/触控笔）：action 0=按下 1=抬起 2=移动 3=取消（bridge.cpp Mouse() 映射）。
    Pointer {
        action: u8,
        #[serde(default)]
        button: u8,
        #[serde(default)]
        x: f32,
        #[serde(default)]
        y: f32,
    },
    /// 键盘：action 0=按下（DOWN）1=抬起（UP），与 OH SDK KeyAction 枚举一致；
    /// `text` 仅在按下且无 ctrl/alt 时由 bridge.cpp 生成（字母/数字/标点）。
    Key {
        action: u8,
        code: i32,
        #[serde(default)]
        ctrl: bool,
        #[serde(default)]
        shift: bool,
        #[serde(default)]
        alt: bool,
        #[serde(default)]
        text: String,
    },
    /// 滚轮/捏合：action 为 OH SDK UI_AXIS_EVENT_ACTION（0=NONE 1=BEGIN 2=UPDATE 3=END 4=CANCEL）。
    Axis {
        action: u8,
        #[serde(default)]
        x: f32,
        #[serde(default)]
        y: f32,
        #[serde(default)]
        dx: f32,
        #[serde(default)]
        dy: f32,
        #[serde(default)]
        zoom: f32,
    },
    /// 窗口/视图失焦（bridge.cpp 的 Blur 与触摸 CANCEL）。
    Blur,
    /// 鼠标悬停离开（bridge.cpp 的 Hover(false)）。
    HoverLeave,
    /// 中文输入法事件（Index.ets sendIme）。op：preedit=候选预览、commit=上屏、
    /// delete=退格（text 为删除字符数）、enter=功能键回车。
    Ime {
        op: String,
        #[serde(default)]
        text: String,
    },
    /// 系统主题运行时切换（EntryAbility syncSystemTheme / onConfigurationUpdate）。
    /// text：'dark' | 'light'（SystemTheme.ets）。不产生 egui 事件——渲染线程
    /// （render.rs run）据此更新 system_theme 宿主状态，每帧注入
    /// `raw_input.system_theme`（egui 0.37：Options::begin_pass 每帧从 RawInput
    /// 消费，ThemePreference::System 据此解析实际明暗；见 memory/mod.rs:360-368）。
    SystemTheme {
        text: String,
    },
}

#[derive(Deserialize, Debug, Clone)]
pub struct TouchPoint {
    /// 触点 id（多点触控区分；egui 暂按单点 Primary 处理，保留供后续多点手势）。
    #[allow(dead_code)]
    pub id: u32,
    pub x: f32,
    pub y: f32,
    #[serde(default)]
    pub pressed: bool,
}

/// 把一条输入翻译成一组 egui 的 `Event`。
///
/// egui 0.37 的每帧输入是显式传入 `Context::run_ui(RawInput, …)` 的（`raw_input.events`），
/// 所以这里做成纯函数：返回本条输入对应的事件列表，由渲染线程累积进待提交队列，
/// 下一帧 `run_ui` 时一次性喂给 egui。
///
/// `ime` 是上游 `softkeyboard::Decoder`（Android shell 同款）：IME 事件经它解码成
/// Preedit/Commit/Text/Key，composing 状态跨调用保持（渲染线程持有同一个 Decoder）。
pub fn translate(input: &Input, scale: f32, ime: &mut notecraft_ui_egui::softkeyboard::Decoder) -> Vec<egui::Event> {
    let inv = 1.0 / scale.max(0.001);
    let mut raw = egui::RawInput::default();
    match input {
        Input::Touch { points } => {
            for p in points {
                let pos = egui::pos2(p.x * inv, p.y * inv);
                // bridge.cpp：pressed = (point.type != UP)。按下/抬起都发 PointerButton，
                // egui 需要显式的 press+release 对才能注册点击。
                raw.events.push(egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: p.pressed,
                    modifiers: egui::Modifiers::NONE,
                });
                raw.events.push(egui::Event::PointerMoved(pos));
            }
        }
        Input::Pointer { action, button, x, y } => {
            let pos = egui::pos2(*x * inv, *y * inv);
            let btn = match button {
                1 => egui::PointerButton::Secondary,
                2 => egui::PointerButton::Middle,
                _ => egui::PointerButton::Primary,
            };
            let modifiers = egui::Modifiers::NONE;
            match action {
                0 => raw.events.push(egui::Event::PointerButton { pos, button: btn, pressed: true, modifiers }),
                1 => raw.events.push(egui::Event::PointerButton { pos, button: btn, pressed: false, modifiers }),
                2 => raw.events.push(egui::Event::PointerMoved(pos)),
                3 => raw.events.push(egui::Event::PointerGone),
                _ => {}
            }
        }
        Input::Key { action, code, ctrl, shift, alt, text } => {
            // OH SDK：DOWN=0、UP=1（native_xcomponent_key_event.h:393-395）。
            let down = *action == 0;
            // 文本只由 bridge.cpp 在按下（且无 ctrl/alt）时生成；按下即注入 egui 文本事件。
            if !text.is_empty() && down {
                raw.events.push(egui::Event::Text(text.clone()));
            }
            if let Some(k) = xcode_to_egui(*code) {
                let modifiers = egui::Modifiers {
                    ctrl: *ctrl,
                    shift: *shift,
                    alt: *alt,
                    ..Default::default()
                };
                raw.events.push(egui::Event::Key {
                    key: k,
                    physical_key: None,
                    pressed: down,
                    repeat: false,
                    modifiers,
                });
            }
        }
        Input::Axis { action, x, y, dx, dy, zoom } => {
            let _ = (x, y);
            // UI_AXIS_EVENT_ACTION：UPDATE=2 是滚动/捏合的移动阶段（BEGIN=1、END=3）。
            // 滚轮折成 egui 的 MouseWheel（Point 单位）。
            if *action == 2 {
                raw.events.push(egui::Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Point,
                    delta: egui::vec2(*dx, *dy),
                    modifiers: egui::Modifiers::NONE,
                    phase: egui::TouchPhase::Move,
                    // egui 0.37 新增字段（0.36 没有）：滚轮来源。XComponent axis 事件
                    // 不区分触控板/物理滚轮，按文档建议置 Unknown。
                    source: egui::MouseWheelSource::Unknown,
                });
            }
            // 捏合缩放通过 axis 事件透传；egui 不直接支持自定义轴，暂以 MouseWheel 近似。
            let _ = zoom;
        }
        Input::Blur => {
            // 失焦/触摸取消：清掉 egui 的指针悬停状态。
            raw.events.push(egui::Event::PointerGone);
        }
        Input::HoverLeave => {
            raw.events.push(egui::Event::PointerGone);
        }
        Input::Ime { op, text } => {
            // 把 ArkTS 的 IME 动作翻成上游 Decoder 的记录格式（U+001E 分隔），
            // 再由 Decoder 解码成 egui 事件——与 Android shell 的键盘记录语义一致：
            //   preedit → `p<text>`（空 text 取消 composing）
            //   commit  → `c<text>`（composing 中=Commit 提交，否则=普通文本）
            //   delete  → N 对 `k67,1,0`+`k67,0,0`（Android KEYCODE_BACKSPACE=67；
            //             N=删除字符数，egui key_pressed 语义下至少一对）
            //   enter   → 一对 `k66,1,0`+`k66,0,0`（Android KEYCODE_ENTER=66）
            let sep = '\u{1e}';
            let record = match op.as_str() {
                "preedit" => format!("p{text}"),
                "commit" => format!("c{text}"),
                "delete" => {
                    let n = text.trim().parse::<usize>().unwrap_or(1).clamp(1, 32);
                    let mut rec = String::new();
                    for i in 0..n {
                        if i > 0 {
                            rec.push(sep);
                        }
                        rec.push_str("k67,1,0");
                        rec.push(sep);
                        rec.push_str("k67,0,0");
                    }
                    rec
                }
                "enter" => "k66,1,0".to_string() + &sep.to_string() + "k66,0,0",
                other => {
                    log::warn!("notecraft unknown ime op: {other:?}");
                    String::new()
                }
            };
            if !record.is_empty() {
                raw.events.extend(ime.events(&record));
            }
        }
        Input::SystemTheme { .. } => {
            // 系统主题不产生 egui 事件：宿主（render.rs run）更新 system_theme 状态，
            // 每帧注入 raw_input.system_theme（egui 0.37 的正规系统主题通道）。
        }
    }
    raw.events
}

/// XComponent 键码 → egui::Key（与 bridge.cpp 的 Key 字符生成互补）。
/// 键码一律取自 OHOS 官方头文件 multimodalinput/oh_key_code.h（SDK 随附），
/// 与 uinput/物理键盘/系统 IME 实际派发值一致；早期版本按 2070 起顺号猜表
/// （2071=Enter、2072=Tab…），与官方表不符，真机按键全被丢弃，已按官方表修正。
fn xcode_to_egui(code: i32) -> Option<egui::Key> {
    use egui::Key::*;
    match code {
        // 字母 A-Z（官方 2017-2042）
        2017..=2042 => {
            let idx = (code - 2017) as usize;
            let letters = [A, B, C, D, E, F, G, H, I, J, K, L, M, N, O, P, Q, R, S, T, U, V, W, X, Y, Z];
            letters.get(idx).copied()
        }
        // 数字 0-9（官方 2000-2009）
        2000..=2009 => {
            let digits = [Num0, Num1, Num2, Num3, Num4, Num5, Num6, Num7, Num8, Num9];
            digits.get((code - 2000) as usize).copied()
        }
        // 方向键（官方 DPAD 2012-2015）
        2012 => Some(ArrowUp),
        2013 => Some(ArrowDown),
        2014 => Some(ArrowLeft),
        2015 => Some(ArrowRight),
        // 标点（官方 2043-2064）
        2043 => Some(Comma),
        2044 => Some(Period),
        2056 => Some(Backtick),
        2057 => Some(Minus),
        2058 => Some(Equals),
        2059 => Some(OpenBracket),
        2060 => Some(CloseBracket),
        2061 => Some(Backslash),
        2062 => Some(Semicolon),
        2063 => Some(Quote),
        2064 => Some(Slash),
        // 控制键（官方 2049-2083）
        2049 => Some(Tab),
        2050 => Some(Space),
        2054 => Some(Enter),
        2055 => Some(Backspace), // KEYCODE_DEL：删光标前字符（与 2071 前向删成对）
        2068 => Some(PageUp),
        2069 => Some(PageDown),
        2070 => Some(Escape),
        2071 => Some(Delete), // KEYCODE_FORWARD_DEL
        2081 => Some(Home),   // KEYCODE_MOVE_HOME
        2082 => Some(End),    // KEYCODE_MOVE_END
        2083 => Some(Insert),
        // 功能键 F1-F12（官方 2090-2101）
        2090..=2101 => {
            let f = [F1, F2, F3, F4, F5, F6, F7, F8, F9, F10, F11, F12];
            f.get((code - 2090) as usize).copied()
        }
        // 纯修饰键（ALT 2045/2046、SHIFT 2047/2048、CTRL 2072/2073、CAPS 2074、
        // META 2076）不产生 egui 按键事件：修饰状态由 bridge 键事件的 modifiers
        // 字段携带；此处若映射成键，单独按/放修饰键会多发一次按键。
        2045 | 2046 | 2047 | 2048 | 2072 | 2073 | 2074 | 2076 => None,
        _ => None,
    }
}