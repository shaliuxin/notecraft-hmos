pub(super) fn discover() -> fontdb::Database {
    let mut database = fontdb::Database::new();
    database.load_system_fonts();
    // HarmonyOS port: the sandbox has no standard Linux font directory, so
    // load_system_fonts() finds nothing and the ribbon font picker reports the
    // catalog unavailable on every frame (log flood). The system faces live in
    // /system/fonts, a path fontdb's own scan does not know about.
    #[cfg(target_env = "ohos")]
    database.load_fonts_dir(std::path::Path::new("/system/fonts"));
    database
}
