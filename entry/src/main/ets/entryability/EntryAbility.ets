import native from 'libnotecraft.so';
import { AbilityConstant, Configuration, UIAbility, Want } from '@kit.AbilityKit';
import { window } from '@kit.ArkUI';
import { BusinessError } from '@kit.BasicServicesKit';
import { publishSystemTheme, systemThemeFromColorMode } from '../SystemTheme';

class SystemThemeInput {
  kind: string = 'system_theme';
  text: string = '';
  constructor(text: string) { this.text = text; }
}

export default class EntryAbility extends UIAbility {
  private syncSystemTheme(colorMode: number | undefined): void {
    const theme = systemThemeFromColorMode(colorMode);
    publishSystemTheme(theme);
    // 初始化时把系统主题推送到 native worker
    try {
      native.input(JSON.stringify(new SystemThemeInput(theme)));
    } catch (error) {
      console.info('NoteCraft system theme input unavailable before native init');
    }
  }

  onCreate(want: Want, _launchParam: AbilityConstant.LaunchParam): void {
    this.syncSystemTheme(this.context.config?.colorMode);
    // 冷启动「打开方式」：want.uri 只出现在 onCreate，写进 AppStorage 让页面消费
    if (want?.uri) {
      AppStorage.setOrCreate('notecraftOpenWant', want.uri);
    }
    console.info('NoteCraft native ability created');
  }

  onNewWant(want: Want): void {
    // 应用已在前台时，系统通过 onNewWant 送来新的文件 URI
    if (want?.uri) {
      AppStorage.setOrCreate('notecraftOpenWant', want.uri);
    }
  }

  onConfigurationUpdate(newConfig: Configuration): void {
    this.syncSystemTheme(newConfig.colorMode);
  }

  onForeground(): void {
    native.active(true);
  }

  onBackground(): void {
    native.active(false);
  }

  onWindowStageCreate(windowStage: window.WindowStage): void {
    // 窗口关闭保存确认（清单铁律第 1 项）：NoteCraft 会产生未保存的笔记文档，
    // 关闭窗口必须先由引擎决策。在 windowWillClose 里无条件调 native.close() 并返回
    // true 拦截本次关闭；渲染线程下一帧向引擎注入 ViewportEvent::Close，引擎
    // before_close()（save_now 写页）后决策：仍脏/冲突 → 发 CancelClose（窗口保留，
    // 本回调不再被触发直到下一次关闭）；已保存 → Rust notify("close") →
    // Index.receive 主动 terminateSelf（不再触发 windowWillClose）。
    // SDK 声明 Callback<void, Promise<boolean>>（@since 15）：true = 拦截，false = 放行。
    try {
      const mainWindow = windowStage.getMainWindowSync();
      mainWindow.on('windowWillClose', async (): Promise<boolean> => {
        console.info('NoteCraft window X: intercepted, forwarding to native close validation');
        try {
          native.close();
          return true;
        } catch (error) {
          console.warn(`NoteCraft native close unavailable: ${(error as Error).message}`);
          return false; // native 未就绪时放行系统关闭作为兜底
        }
      });
      console.info('NoteCraft close interceptor registered');
    } catch (error) {
      console.warn(`NoteCraft windowWillClose unavailable: ${(error as Error).message}`);
    }
    if (AppStorage.get<string>('notecraftSystemTheme') === undefined) {
      this.syncSystemTheme(this.context.config?.colorMode);
    }
    windowStage.loadContent('pages/Index', (error: BusinessError) => {
      if (error.code) {
        console.error(`NoteCraft page failed: ${error.code} ${error.message}`);
      }
    });
  }
}