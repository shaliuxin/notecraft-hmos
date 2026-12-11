//! 最小 `sys-locale` shim —— 供 NoteCraft 鸿蒙移植在没有标准 POSIX locale 环境里编译。
//!
//! NoteCraft 只在 `crates/ui-egui/src/spelling.rs:134` 用 `sys_locale::get_locale()`
//! （拼写检查的系统语言提示）。鸿蒙上没有 `LC_*`/`LANG` 环境保证，这里优先读进程 env
//! `CRAFT_SYSTEM_LOCALE`——由 anicraft 同源的 `ac_init` 用 ArkTS `i18n.System` 传入的
//! 真实 BCP-47 标签（如 `zh-Hans-CN` / `en-US`）写入，从而跟随系统语言。
//!
//! 未设置时返回 `None`（拼写检查用其自带默认，不猜语言）。
//! UI 界面语言不走这里：craft-i18n 的 `system_lang()` 在 OHOS 走 POSIX env 解析
//! （`LANGUAGE`/`LC_ALL`/`LC_MESSAGES`/`LANG`），由任务 #4 的 i18n 接线负责。

/// 系统界面语言（BCP 47 tag）：取 `CRAFT_SYSTEM_LOCALE`，未设置则 `None`。
pub fn get_locale() -> Option<String> {
    if let Ok(l) = std::env::var("CRAFT_SYSTEM_LOCALE") {
        let t = l.trim();
        if !t.is_empty() {
            return Some(t.to_string());
        }
    }
    None
}