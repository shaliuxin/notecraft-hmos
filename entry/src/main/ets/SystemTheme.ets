// NoteCraft 系统主题工具：将 OHOS 的 colorMode 映射为 'dark' / 'light' 字符串，
// 供 Rust 侧（egui 主题）与 ArkTS 侧（启动遮罩）共用同一套判定。
export const SYSTEM_THEME_DARK: string = 'dark';
export const SYSTEM_THEME_LIGHT: string = 'light';

export function systemThemeFromColorMode(colorMode: number | undefined): string {
  // Configuration.ColorMode: COLOR_MODE_NOT_SET=0, DARK=1, LIGHT=2
  if (colorMode === 1) {
    return SYSTEM_THEME_DARK;
  }
  if (colorMode === 2) {
    return SYSTEM_THEME_LIGHT;
  }
  return SYSTEM_THEME_LIGHT;
}

// 把主题写进 AppStorage，供页面（Index.ets 启动遮罩等）响应式消费。
export function publishSystemTheme(theme: string): void {
  AppStorage.setOrCreate('notecraftSystemTheme', theme);
}