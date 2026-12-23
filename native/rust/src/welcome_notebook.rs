//! 首用向导 Welcome notebook 安装（鸿蒙适配层，**不改任何上游 crate**）。
//!
//! # 为什么需要这个模块
//!
//! 上游桌面入口（`apps/notecraft/src/main.rs:369`）与安卓入口（`android/src/activity.rs:74`）
//! 都把「生成的 demo payload」放在可执行文件旁 / APK assets，经 `notecraft_setup::install_edition`
//! 装成应用管理笔记本。鸿蒙适配层此前在 `render.rs` 把 `welcome_notebook_setup` 接成恒
//! `Ok(None)` 的桩，注释写「无需安装」——这是错的：上游 `app.rs:2785`
//! `install_welcome_notebook` 对返回值做 `.ok_or_else("...reported no install")`，
//! 而首用向导的 `add_demo` **默认就是 true**（`app.rs:2564`、`app.rs:2754`），于是默认路径
//! 点「完成」永远返回 Err、`*error = Some(message)`、对话框保持打开——**首用向导死锁**。
//!
//! # 修法
//!
//! 不捆绑上游 73MB 的 `docs/demo/DemoNotebook`（会让 HAP 显著增重），改为在**运行时生成一个
//! 「最小但完整」的合法 payload**，结构精确匹配上游 `notecraft_setup::validate_edition`
//! 的校验要求（也匹配其测试夹具 `apps/notecraft-setup/src/lib.rs:366`）：
//!
//! - `payload/<format>/_node.toml`（kind = "notebook"）
//! - `payload/<format>/00-start/welcome/index.html`（html）/ `index.md`（cmgfm）
//! - `payload/<format>/` 下恰好 18 个 `NN-xx` 语言目录（NN ∈ 10..=27，xx 为 2 个小写字母；
//!   v0.0.34 上游新增 `25-pt`（15 → 16），v0.0.35 新增 `26-uk`（16 → 17），
//!   v0.0.42 新增 `27-hu`（17 → 18），见 `apps/notecraft-setup/src/lib.rs` validate_edition）
//!
//! 然后交给上游 `notecraft_setup::install_edition` / `install_edition_if_unchanged` 校验并安装
//! （与桌面/安卓同一条安装路径，保证引擎能识别）。安装后 Best-effort 清理临时 payload。
//!
//! 这样首用向导默认路径不再死锁，且 HAP 不增重。Welcome notebook 的演示内容是最小化的
//! （18 个语言分区为空分区、welcome 页为简短欢迎语）；如需上游完整 DemoNotebook 内容，
//! 可改为捆绑压缩 payload 后在此处解包安装（后续可选项）。

use std::path::{Path, PathBuf};

/// 上游 `validate_edition` 要求的 18 个语言目录编号（NN ∈ 10..=27，xx 为 2 个小写字母）。
/// 与 `apps/notecraft-setup/src/lib.rs` 测试夹具、`docs/demo/DemoNotebook` 完全一致。
/// **升级上游版本时必须核对此表**：v0.0.34 新增 (25, "pt")，v0.0.35 新增 (26, "uk")，
/// v0.0.42 新增 (27, "hu")（匈牙利语 Welcome notebook 分区）。
const LANG_DIRS: [(u8, &str); 18] = [
    (10, "en"),
    (11, "es"),
    (12, "fr"),
    (13, "de"),
    (14, "hi"),
    (15, "ru"),
    (16, "zh"),
    (17, "ja"),
    (18, "ko"),
    (19, "tr"),
    (20, "ar"),
    (21, "fa"),
    (22, "ur"),
    (23, "he"),
    (24, "pl"),
    (25, "pt"),
    (26, "uk"),
    (27, "hu"),
];

/// 生成最小合法 payload 并经上游安装逻辑装成 Welcome notebook。
///
/// `notebooks_root` 是引擎的笔记本根目录（`session.root()`）；`format` 是
/// `PageFormat::id()`（"html" / "cmgfm"）；`expected_manifest` 为 None 时是首用安装
/// （无条件替换），为 Some 时是升级安装（仅当已装树仍匹配清单才替换）。
/// 返回安装后的笔记本目录（升级被守卫拦下时为 None）。
pub fn install(notebooks_root: &Path, format: &str, expected_manifest: Option<&str>) -> Result<Option<PathBuf>, String> {
    let payload = stage_payload(notebooks_root, format).map_err(|error| format!("cannot stage the Welcome notebook payload: {error}"))?;
    let result = match expected_manifest {
        Some(expected) => notecraft_setup::install_edition_if_unchanged(&payload, notebooks_root, format, expected),
        None => notecraft_setup::install_edition(&payload, notebooks_root, format).map(Some),
    };
    // Best-effort 清理临时 payload（安装已把内容复制进 notebooks_root，payload 不再需要）。
    let _ = std::fs::remove_dir_all(&payload);
    result.map_err(|error| error.to_string())
}

/// 在 `notebooks_root` 的父目录（应用沙箱内、必定可写）下生成最小合法 payload，返回 payload 根。
/// payload 根下是 `<format>/...`（`install_edition` 读取 `payload.join(format)`）。
fn stage_payload(notebooks_root: &Path, format: &str) -> std::io::Result<PathBuf> {
    let base = notebooks_root.parent().unwrap_or(notebooks_root);
    let root = base.join(format!(".notecraft-welcome-payload-{format}"));
    // 每次重建，避免上次残留干扰。
    let _ = std::fs::remove_dir_all(&root);
    let variant = root.join(format);
    std::fs::create_dir_all(variant.join("00-start/welcome"))?;
    std::fs::write(variant.join("_node.toml"), notebook_toml(format))?;
    std::fs::write(variant.join("00-start/_node.toml"), section_toml("Start here", 10))?;
    std::fs::write(variant.join("00-start/welcome").join(page_file(format)), welcome_page(format))?;
    for (number, language) in LANG_DIRS {
        let dir = variant.join(format!("{number}-{language}"));
        std::fs::create_dir_all(&dir)?;
        std::fs::write(dir.join("_node.toml"), section_group_toml(language, number))?;
    }
    Ok(root)
}

fn page_file(format: &str) -> &'static str {
    if format == "cmgfm" { "index.md" } else { "index.html" }
}

/// 根笔记本元数据：字段集与真实 `docs/demo/DemoNotebook/html/_node.toml` 一致。
fn notebook_toml(format: &str) -> String {
    format!(
        "kind = \"notebook\"\ntitle = \"Welcome to NoteCraft\"\nid = \"{:018x}\"\nformat = \"{format}\"\norder = 10\ncolor = \"purple\"\ncreated = \"2026-01-01T00:00:00Z\"\n",
        stable_id(format)
    )
}

/// 文件夹（section）元数据。
fn section_toml(title: &str, order: u16) -> String {
    format!("kind = \"section\"\ntitle = \"{title}\"\nid = \"{:018x}\"\norder = {order}\ncreated = \"2026-01-01T00:00:00Z\"\n", stable_id(title))
}

/// 语言分区（section-group）元数据。title 用语言代码（最小化；引擎不要求本地化标题）。
fn section_group_toml(language: &str, number: u8) -> String {
    format!(
        "kind = \"section-group\"\ntitle = \"{language}\"\nid = \"{:018x}\"\norder = {}\ncreated = \"2026-01-01T00:00:00Z\"\n",
        stable_id(language),
        100 + u16::from(number)
    )
}

/// 由字符串派生一个稳定的 18 位十六进制 id（FNV-1a  twice，凑满 72 bit）。仅用于让
/// `_node.toml` 的 id 字段看起来像上游的真实 id；引擎把它当不透明标识符。
fn stable_id(text: &str) -> u64 {
    let mut hash: u64 = 0xcbf29ce484222325;
    for byte in text.bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash ^ text.len() as u64
}

/// Welcome 页内容：html 版带 notecraft meta 头（与真实页一致），cmgfm 版为 Markdown。
fn welcome_page(format: &str) -> String {
    if format == "cmgfm" {
        return "---\nnotecraft:id: welcome\nnotecraft:order: 10\n---\n\n# Welcome to NoteCraft\n\n笔记就是普通文件夹里的普通文件。这是你的第一个笔记本。\n".to_string();
    }
    "<!doctype html>\n<html>\n<head>\n<meta charset=\"utf-8\">\n<title>Welcome to NoteCraft</title>\n<meta name=\"notecraft:id\" content=\"welcome\">\n<meta name=\"notecraft:order\" content=\"10\">\n</head>\n<body>\n<h1>Welcome to NoteCraft</h1>\n<p>笔记就是普通文件夹里的普通文件。这是你的第一个笔记本。</p>\n</body>\n</html>\n".to_string()
}