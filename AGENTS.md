# AGENTS.md — NoteCraft HarmonyOS 移植

> ⭐ **关窗保存确认铁律 12 项必查清单**：任何改动（尤其上游升级、关窗链路、宿主帧顺序）提交前必须对照《移植报告.md》逐项复查；第 1、5、6 项每次上游升级重新 grep；第 10 项真机三态人工验收不可省略、不可用合成点击替代（2-in-1 多窗口合成器会误路由）。
> 出处：mingh，《craft-鸿蒙移植通用检查清单》（C:/Users/mingh/WorkBuddy/2026-11-01-23-18-01/craft-鸿蒙移植通用检查清单.md，文首「⭐ 必查清单」节）。

## 关键文件

- `native/rust/src/render.rs` — 渲染线程、关窗 close_pending、系统主题注入、IME 显隐
- `native/rust/src/input.rs` — Input 枚举（Ime / SystemTheme 变体）
- `native/rust/src/lib.rs` — ac_* N-API 导出、数据路径 env、rfd hook 注册
- `native/rust/shim/rfd/` — 文件对话框 hook shim（pick_* 走宿主缝）
- `native/rust/crates/ui-egui/src/system_fonts.lnx.rs` — OHOS 分支加载 /system/fonts
- `entry/src/main/ets/entryability/EntryAbility.ets` — windowWillClose 无条件拦截
- `entry/src/main/ets/pages/Index.ets` — receive 分发（close / open / save / folder / file_dialog）、onBackPress
- `entry/src/main/cpp/bridge.cpp` — N-API 桥（NotifyRust 原样 JSON 透传）

## 不要做

- 不要用合成点击做交互验收（清单第 12 项）。
- 不要反向推断关窗（「本帧没有 CancelClose」≠「无未保存」）。
- 不要在 Rust 侧替引擎发 ViewportCommand::Close。
- 不要改 bundleName / 加应用名后缀 / 自创图标。