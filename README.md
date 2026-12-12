# NoteCraft HarmonyOS 移植

NoteCraft v0.0.32（纯 Rust + egui 0.37 + wgpu 30 GLES）的 HarmonyOS 移植：ArkTS（UIAbility + XComponent）+ C++ N-API 桥 + Rust staticlib，双 ABI（arm64-v8a + x86_64）。

> ⭐ **关窗保存确认铁律 12 项必查清单**：本类移植任务交付前必须逐项打勾，缺一项不算闭环；交互类验收（关窗三态、IME、剪贴板、文件对话框）在 2-in-1 多窗口设备上**一律请用户手点，不发合成点击**。完整 12 项见《移植报告.md》。
> 出处：mingh，《craft-鸿蒙移植通用检查清单》（C:/Users/mingh/WorkBuddy/2026-11-01-23-18-01/craft-鸿蒙移植通用检查清单.md，文首「⭐ 必查清单」节）。

## 构建

```bash
bash scripts/build_native.sh   # Rust 双 ABI release
# HAP：需 DEVECO_SDK_HOME / NODE_HOME / JAVA_HOME 指向 DevEco Studio
hvigorw assembleHap --mode module -p product=default -p buildMode=release --no-daemon
hdc install -r -d entry/build/default/outputs/default/entry-default-signed.hap
```

## 铁律备忘

- 包名 `cn.shaliuxin.notecraft` 专属，永久不可改；应用显示名 NoteCraft（不加后缀）；versionCode 机械映射上游版本。
- 图标沿用上游原版（md5 6552a78f6d8a51ed490b8576b3458be5）。
- i18n 复用上游 craft-i18n（REUSE 已核实），不自造翻译系统。