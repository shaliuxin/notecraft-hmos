import native from 'libnotecraft.so';
import { common } from '@kit.AbilityKit';
import { fileIo, fileUri, picker } from '@kit.CoreFileKit';
import { i18n } from '@kit.LocalizationKit';
import { BusinessError, deviceInfo, pasteboard } from '@kit.BasicServicesKit';
import { display } from '@kit.ArkUI';
import { inputMethod } from '@kit.IMEKit';
import { SYSTEM_THEME_DARK, SYSTEM_THEME_LIGHT } from '../SystemTheme';

// 镜像 Rust 侧 native/rust/src/lib.rs 反序列化的 Config 结构
class NativeConfig {
  files: string;
  documents: string;
  scale: number;
  language: string;
  systemLocale: string;
  displayP3: boolean;
  systemTheme: string;
  fullscreen: boolean;
  deviceType: string;
  widthVp: number;
  constructor(files: string, documents: string, scale: number, language: string, systemLocale: string,
              displayP3: boolean, systemTheme: string, fullscreen: boolean, deviceType: string, widthVp: number) {
    this.files = files;
    this.documents = documents;
    this.scale = scale;
    this.language = language;
    this.systemLocale = systemLocale;
    this.displayP3 = displayP3;
    this.systemTheme = systemTheme;
    this.fullscreen = fullscreen;
    this.deviceType = deviceType;
    this.widthVp = widthVp;
  }
}

/**
 * 系统语言的完整 BCP-47 标签（如 zh-Hans-CN）。
 * getSystemLocale 在个别设备上可能不可用，退回只带语言的 getSystemLanguage。
 */
function systemLocaleTag(): string {
  try {
    const locale = i18n.System.getSystemLocale();
    if (locale && locale.length > 0) {
      return locale;
    }
  } catch (error) {
    console.info(`System locale unavailable: ${(error as Error).message}`);
  }
  return i18n.System.getSystemLanguage();
}

/**
 * 对 file:// URI 里的百分号（%xx）解码，得到真实可读文件名
 */
function percentDecodeName(s: string): string {
  if (!s || s.length === 0) { return s; }
  try {
    if (s.includes('://')) {
      const parts = s.split('/');
      for (let i = 1; i < parts.length; i++) { parts[i] = decodeURIComponent(parts[i]); }
      return parts.join('/');
    }
    return decodeURIComponent(s);
  } catch (error) {
    return s;
  }
}

function percentEncodePath(uri: string): string {
  try {
    const parts = uri.split('/');
    for (let i = 1; i < parts.length; i++) { parts[i] = encodeURIComponent(parts[i]); }
    return parts.join('/');
  } catch (error) {
    return uri;
  }
}

class NativeMessage { kind: string = ''; text: string = ''; }

@Entry
@Component
struct Index {
  @State private failure: string = '';
  @State private initialized: boolean = false;
  @State private startupVisible: boolean = true;
  @State private startupOpacity: number = 1;
  private alive: boolean = false;
  private generation: number = 0;
  private context: common.UIAbilityContext = this.getUIContext().getHostContext() as common.UIAbilityContext;
  @State private deviceScale: number = 1;
  // 中文输入法（官方「自定义编辑框」方案，与 VectorCraft/GridCraft 同一修法）：
  // attach 前必须先有一个获焦的 ArkUI 编辑组件（XComponent 原生表面不算），
  // 且监听器必须在 attach 成功之后注册（提前注册抛 12800009，键盘完全不弹）。
  private imeController: inputMethod.InputMethodController | undefined = undefined;
  private imeAttached: boolean = false;
  private imeShown: boolean = false;
  private imeInComposition: boolean = false;
  private imeBound: boolean = false;
  private imeWanted: boolean = false;
  // 硬件键盘修饰键状态：IME 锚点持焦期间 onKeyEvent 会截获硬件事件；修饰键自身
  // 不产生文本，需要自行跟踪。键码取自 SDK 官方头文件
  // multimodalinput/oh_key_code.h：CTRL=2072/2073、SHIFT=2047/2048、ALT=2045/2046。
  private keyCtrl: boolean = false;
  private keyShift: boolean = false;
  private keyAlt: boolean = false;
  // 系统「打开方式」：EntryAbility 把 want.uri 写进 AppStorage
  @StorageLink('notecraftOpenWant') @Watch('onOpenWantChanged') private openWantUri: string = '';

  aboutToAppear(): void {
    console.info('NoteCraft native page appearing');
    this.alive = true;
    this.generation++;
    this.initializeHost(this.generation);
    this.drainOpenWant();
    setTimeout((): void => { this.hideStartup(); }, 4000);
  }

  aboutToDisappear(): void {
    this.alive = false;
    this.generation++;
    this.initialized = false;
    native.active(false);
  }

  // 返回键 / 返回手势：转发为 Escape 按键
  onBackPress(): boolean {
    if (!this.alive) {
      return false;
    }
    try {
      native.input(JSON.stringify({ kind: 'key', code: 2070, action: 0, text: '', ctrl: false, shift: false, alt: false }));
      native.input(JSON.stringify({ kind: 'key', code: 2070, action: 1, text: '', ctrl: false, shift: false, alt: false }));
    } catch (error) {
      console.warn(`NoteCraft back key forward failed: ${(error as Error).message}`);
    }
    return true;
  }

  private async initializeHost(generation: number): Promise<void> {
    try {
      let scale: number = this.getUIContext().vp2px(1);
      this.deviceScale = scale;
      let systemTheme = AppStorage.get<string>('notecraftSystemTheme') ?? '';
      if (systemTheme !== SYSTEM_THEME_DARK && systemTheme !== SYSTEM_THEME_LIGHT) {
        systemTheme = '';
      }
      const filesDir = this.context.filesDir;
      const documents = filesDir + '/Documents';
      try { fileIo.mkdirSync(documents, true); } catch (e) { /* exists */ }
      native.init(JSON.stringify(new NativeConfig(
          filesDir, documents, scale, i18n.System.getSystemLanguage(), systemLocaleTag(), false, systemTheme,
          false, deviceInfo.deviceType, this.getUIContext().px2vp(display.getDefaultDisplaySync().width))),
        (id: number, message: string, data: ArrayBuffer): void => { this.receive(id, message, data); });
      this.initialized = true;
      this.failure = '';
    } catch (error) {
      if (this.alive && generation === this.generation) { this.failure = (error as Error).message; }
    }
  }

  private onOpenWantChanged(): void {
    this.drainOpenWant();
  }

  private drainOpenWant(): void {
    if (!this.alive || !this.initialized) { return; }
    const uri = this.openWantUri;
    if (!uri || uri.length === 0) { return; }
    this.openWantUri = '';
    this.openWant(uri);
  }

  private openWant(uri: string): void {
    try {
      const path = new fileUri.FileUri(uri).path;
      const rawName = path.length > 0 ? path.substring(path.lastIndexOf('/') + 1) : 'note';
      const name = percentDecodeName(rawName);
      let bytes: ArrayBuffer;
      try {
        const file = fileIo.openSync(uri, fileIo.OpenMode.READ_ONLY);
        bytes = this.readAll(file.fd);
        fileIo.closeSync(file);
      } catch (uriErr) {
        console.warn(`NoteCraft open want: URI open failed (${(uriErr as Error).message}); trying path`);
        const file = fileIo.openSync(percentDecodeName(path), fileIo.OpenMode.READ_ONLY);
        bytes = this.readAll(file.fd);
        fileIo.closeSync(file);
      }
      native.open(name, bytes);
      console.info(`NoteCraft open want: ${name} (${bytes.byteLength} bytes)`);
    } catch (error) {
      const err = error as Error;
      console.error(`NoteCraft open want failed: ${err.message}\n${err.stack ?? ''}`);
    }
  }

  private readAll(fd: number): ArrayBuffer {
    const chunks: ArrayBuffer[] = [];
    let total = 0;
    const bufSize = 1024 * 1024;
    while (true) {
      const buf = new ArrayBuffer(bufSize);
      const n = fileIo.readSync(fd, buf);
      if (n <= 0) { break; }
      chunks.push(n === bufSize ? buf : buf.slice(0, n));
      total += n;
    }
    const out = new Uint8Array(total);
    let offset = 0;
    for (const c of chunks) {
      out.set(new Uint8Array(c), offset);
      offset += c.byteLength;
    }
    return out.buffer;
  }

  private receive(id: number, message: string, data: ArrayBuffer): void {
    const request = JSON.parse(message) as NativeMessage;
    console.info(`NoteCraft native ${request.kind}: ${request.text}`);
    if (!this.alive) {
      if (id > 0) { native.reply(id, false, 'cancelled', new ArrayBuffer(0)); }
      return;
    }
    if (request.kind === 'error') {
      this.failure = request.text;
    } else if (request.kind === 'ready' || request.kind === 'first_frame') {
      this.failure = '';
      if (request.kind === 'first_frame') { this.revealEditor(); }
    } else if (request.kind === 'close') {
      console.info('NoteCraft native close confirmed: terminating ability');
      this.context.terminateSelf();
    } else if (request.kind === 'url') {
      this.context.startAbility({ action: 'ohos.want.action.viewData', uri: request.text })
        .catch((error: BusinessError) => { console.error(`External link: ${error.message}`); });
    } else if (request.kind === 'open' || request.kind === 'file') {
      this.pickDocument(id, false);
    } else if (request.kind === 'download') {
      this.downloadSave(id, request.text, data);
    } else if (request.kind === 'save') {
      this.saveExport(id, request.text);
    } else if (request.kind === 'folder') {
      this.pickFolder(id);
    } else if (request.kind === 'ime') {
      this.setImeKeyboard(request.text === 'show');
    } else if (request.kind === 'clipboard_get') {
      this.clipboardGet(id);
    } else if (request.kind === 'clipboard_set') {
      this.clipboardSet(request.text);
    }
  }

  // ===================== 剪贴板（任务 #4 宿主缝） =====================
  // 读：系统粘贴板主文本。真机验证（twindesk ClipSync）：无 READ_PASTEBOARD 权限时
  // getDataSync().getPrimaryText() 返回空串而非抛 201——与「剪贴板无文本」同语义，
  // 引擎按 None 处理（粘贴动作无内容），不崩溃。
  private clipboardGet(id: number): void {
    try {
      const text = pasteboard.getSystemPasteboard().getDataSync().getPrimaryText();
      native.reply(id, true, text, new ArrayBuffer(0));
    } catch (error) {
      console.warn(`NoteCraft clipboard get failed: ${(error as Error).message}`);
      native.reply(id, false, 'clipboard unavailable', new ArrayBuffer(0));
    }
  }

  // 写：setData 无需权限（真机验证）。fire-and-forget，Rust 侧 id=0 不等回包。
  private clipboardSet(text: string): void {
    try {
      const data = pasteboard.createData(pasteboard.MIMETYPE_TEXT_PLAIN, text);
      pasteboard.getSystemPasteboard().setDataSync(data);
      console.info(`NoteCraft clipboard set: ${text.length} chars`);
    } catch (error) {
      console.warn(`NoteCraft clipboard set failed: ${(error as Error).message}`);
    }
  }

  // ===================== 中文输入法（IME） =====================
  private imeControllerOrGet(): inputMethod.InputMethodController | undefined {
    if (this.imeController) {
      return this.imeController;
    }
    try {
      const controller: inputMethod.InputMethodController = inputMethod.getController();
      this.imeController = controller;
      return controller;
    } catch (error) {
      console.error(`NoteCraft IME controller failed: ${(error as Error).message}`);
      return undefined;
    }
  }

  private bindImeListeners(controller: inputMethod.InputMethodController): void {
    if (this.imeBound) {
      return;
    }
    try {
      controller.on('insertText', (text: string): void => {
        // 上屏即必然结束组合：在此复位标志。防止英文/直上屏路径未触发 finishTextPreview 时
        // imeInComposition 卡在 true，导致后续 deleteLeft 被永久抑制（搜索框退格失效根因）。
        this.imeInComposition = false;
        this.sendIme('commit', text);
      });
      controller.on('setPreviewText', (text: string, _range: inputMethod.Range): void => {
        this.imeInComposition = (text.length > 0);
        this.sendIme('preedit', text);
      });
      controller.on('finishTextPreview', (): void => { this.imeInComposition = false; this.sendIme('preedit', ''); });
      controller.on('deleteLeft', (length: number): void => {
        if (!this.imeInComposition) { this.sendIme('delete', String(length)); }
      });
      controller.on('sendFunctionKey', (_key: inputMethod.FunctionKey): void => { this.sendIme('enter', ''); });
      controller.on('sendKeyboardStatus', (status: inputMethod.KeyboardStatus): void => {
        this.imeShown = (status === inputMethod.KeyboardStatus.SHOW);
      });
      this.imeBound = true;
      console.info('NoteCraft IME listeners bound');
    } catch (error) {
      console.warn(`NoteCraft IME bind failed: ${(error as Error).message}`);
    }
  }

  private async setImeKeyboard(show: boolean): Promise<void> {
    if (!this.alive) {
      return;
    }
    this.imeWanted = show;
    const controller = this.imeControllerOrGet();
    if (!controller) {
      return;
    }
    if (show) {
      try {
        this.getUIContext().getFocusController().requestFocus('notecraft-ime-anchor');
      } catch (error) {
        console.warn(`NoteCraft IME anchor focus failed: ${(error as Error).message}`);
      }
      try {
        await controller.attach(true, this.imeTextConfig());
        this.imeAttached = true;
        this.imeShown = true;
        console.info('NoteCraft IME attached');
      } catch (error) {
        console.warn(`NoteCraft IME attach failed: ${(error as Error).message}`);
        try {
          await controller.showTextInput(inputMethod.RequestKeyboardReason.OTHER);
          this.imeAttached = true;
          this.imeShown = true;
        } catch (e2) {
          console.warn(`NoteCraft IME show failed: ${(e2 as Error).message}`);
        }
      }
      if (this.imeAttached) {
        this.bindImeListeners(controller);
        try {
          await controller.showTextInput(inputMethod.RequestKeyboardReason.TOUCH);
        } catch (error) {
          console.warn(`NoteCraft IME touch-show failed: ${(error as Error).message}`);
        }
      }
    } else {
      this.imeInComposition = false;
      try {
        if (this.imeAttached) { await controller.hideTextInput(); }
      } catch (error) {
        console.warn(`NoteCraft IME hide failed: ${(error as Error).message}`);
      }
      try {
        if (this.imeAttached) { await controller.detach(); }
      } catch (error) {
        // 未绑定 / 重复 detach：忽略
      }
      this.imeAttached = false;
      this.imeShown = false;
    }
  }

  private imeTextConfig(): inputMethod.TextConfig {
    return {
      inputAttribute: {
        textInputType: inputMethod.TextInputType.TEXT,
        enterKeyType: inputMethod.EnterKeyType.NEWLINE,
        consumeKeyEvents: true,
      },
    };
  }

  private sendIme(op: string, text: string): void {
    if (!this.alive) {
      return;
    }
    native.input(JSON.stringify({ kind: 'ime', op, text }));
  }

  private async pickDocument(id: number, _gallery: boolean): Promise<void> {
    const generation = this.generation;
    try {
      const uris = await new picker.DocumentViewPicker(this.context).select(new picker.DocumentSelectOptions());
      if (!this.alive || generation !== this.generation || uris.length === 0) {
        console.info(`NoteCraft pick open: cancelled`);
        native.reply(id, false, 'cancelled', new ArrayBuffer(0));
        return;
      }
      const uriStr = uris[0];
      const info = new fileUri.FileUri(uriStr);
      const baseName = percentDecodeName(info.name || uriStr.substring(uriStr.lastIndexOf('/') + 1) || 'note');
      console.info(`NoteCraft pick open: uri=${uriStr} path=${info.path} name=${baseName}`);

      const inbox = this.context.filesDir + '/.inbox';
      try {
        fileIo.mkdirSync(inbox, true);
      } catch (e) { /* exists */ }
      const dst = inbox + '/' + Date.now() + '_' + baseName;
      try {
        fileIo.copyFileSync(uriStr, dst);
      } catch (uriErr) {
        console.warn(`NoteCraft pick open: copySync by URI failed; trying decoded path`);
        fileIo.copyFileSync(info.path, dst);
      }
      const size = fileIo.statSync(dst).size;
      console.info(`NoteCraft pick open: copied ${size} bytes -> ${dst}`);
      native.reply(id, true, dst, new ArrayBuffer(0));
    } catch (error) {
      const err = error as Error;
      console.error(`NoteCraft pick open FAILED: ${err.message}\n${err.stack ?? ''}`);
      native.reply(id, false, String(err.message ?? error), new ArrayBuffer(0));
    }
  }

  // 导出：把 NoteCraft 交来的文件字节写到用户所选位置
  private async downloadSave(id: number, name: string, bytes: ArrayBuffer): Promise<void> {
    const generation = this.generation;
    try {
      if (!this.alive || generation !== this.generation) {
        native.reply(id, false, 'cancelled', new ArrayBuffer(0));
        return;
      }
      const suggestedName = name.length > 0 ? name : 'note.notecraft';
      const options = new picker.DocumentSaveOptions();
      options.newFileNames = [suggestedName];
      const uris = await new picker.DocumentViewPicker(this.context).save(options);
      if (!this.alive || generation !== this.generation || !uris || uris.length === 0) {
        native.reply(id, false, 'cancelled', new ArrayBuffer(0));
        return;
      }
      this.writeSave(id, uris[0], bytes);
    } catch (error) {
      const err = error as Error;
      console.error(`NoteCraft download FAILED: ${err.message}`);
      native.reply(id, false, String(err.message ?? error), new ArrayBuffer(0));
    }
  }

  private writeSave(id: number, uri: string, bytes: ArrayBuffer): void {
    if (!uri || uri.length === 0) {
      native.reply(id, false, 'no save target uri', new ArrayBuffer(0));
      return;
    }
    const targets: string[] = [uri];
    const enc = percentEncodePath(uri);
    if (enc !== uri) { targets.push(enc); }
    let lastErr = '';
    for (const target of targets) {
      try {
        const file = fileIo.openSync(target, fileIo.OpenMode.READ_WRITE | fileIo.OpenMode.CREATE | fileIo.OpenMode.TRUNC);
        try {
          fileIo.writeSync(file.fd, bytes);
        } finally {
          fileIo.closeSync(file);
        }
        console.info(`NoteCraft save: wrote ${bytes.byteLength} bytes -> ${target}`);
        native.reply(id, true, target, new ArrayBuffer(0));
        return;
      } catch (error) {
        lastErr = String((error as Error).message ?? error);
        console.warn(`NoteCraft save write: openSync failed for ${target}: ${lastErr}`);
      }
    }
    console.error(`NoteCraft save write FAILED: ${lastErr}`);
    native.reply(id, false, lastErr, new ArrayBuffer(0));
  }

  // ===================== 导出保存（'save' kind，任务 #4 宿主缝） =====================
  // v1 策略（事实依据）：引擎 save_file() 拿到路径后自己 std::fs::write（app.rs:11561、
  // 7609 telemetry、20373 PDF），而 OHOS 的 std::fs 只认沙箱真实路径——DocumentSaveOptions
  // 返回的 file:// URI 它写不了（写失败引擎会在状态栏报「无法写入」）。所以回沙箱内
  // exports/ 下的真实路径：目录先建好，引擎直接写成功，状态栏显示路径。
  // 已知限制（记入移植报告）：用户无法从文件管理器浏览该目录；v2 可改走 download 式
  // 通道（引擎字节经 FileDownload 送 ArkTS DocumentSaveOptions 写用户所选位置）。
  private saveExport(id: number, name: string): void {
    try {
      const exports = this.context.filesDir + '/exports';
      try { fileIo.mkdirSync(exports, true); } catch (e) { /* exists */ }
      // 引擎建议名可能含文件系统敏感字符，统一替换（引擎自产名均为安全名，防御性处理）。
      const suggested = (name.length > 0 ? name : 'export.notecraft').replace(/[\/\\:*?"<>|]/g, '_');
      // 时间戳前缀防同名覆盖（引擎不处理重名冲突）。
      const dst = exports + '/' + Date.now() + '_' + suggested;
      console.info(`NoteCraft save export target: ${dst}`);
      native.reply(id, true, dst, new ArrayBuffer(0));
    } catch (error) {
      console.error(`NoteCraft save export failed: ${(error as Error).message}`);
      native.reply(id, false, String((error as Error).message ?? error), new ArrayBuffer(0));
    }
  }

  // ===================== 文件夹选择（'folder' kind，任务 #4 宿主缝） =====================
  // OHOS 无公开目录选择器（DocumentViewPicker 只选文件），v1 近似：用户选任意文件后
  // 回该文件的父目录。引擎随后在该目录读笔记本节点（read_node/load_notebooks，
  // app.rs:7906-7909）；若应用对该目录无读权限，引擎按「空文件夹」处理并提示。
  // 已知限制（记入移植报告）：v2 可考虑让用户直接输入沙箱内笔记本路径。
  private async pickFolder(id: number): Promise<void> {
    const generation = this.generation;
    try {
      const uris = await new picker.DocumentViewPicker(this.context).select(new picker.DocumentSelectOptions());
      if (!this.alive || generation !== this.generation || uris.length === 0) {
        console.info('NoteCraft pick folder: cancelled');
        native.reply(id, false, 'cancelled', new ArrayBuffer(0));
        return;
      }
      const uriStr = uris[0];
      const info = new fileUri.FileUri(uriStr);
      const path = (info.path && info.path.length > 0) ? info.path : percentDecodeName(uriStr);
      const idx = path.lastIndexOf('/');
      if (idx <= 0) {
        console.warn(`NoteCraft pick folder: no parent directory for ${path}`);
        native.reply(id, false, 'no parent directory', new ArrayBuffer(0));
        return;
      }
      const parent = path.substring(0, idx);
      console.info(`NoteCraft pick folder: uri=${uriStr} parent=${parent}`);
      native.reply(id, true, parent, new ArrayBuffer(0));
    } catch (error) {
      const err = error as Error;
      console.error(`NoteCraft pick folder FAILED: ${err.message}\n${err.stack ?? ''}`);
      native.reply(id, false, String(err.message ?? error), new ArrayBuffer(0));
    }
  }

  private hideStartup(): void {
    if (!this.alive || !this.startupVisible) { return; }
    this.startupOpacity = 0;
    this.startupVisible = false;
  }

  private revealEditor(): void {
    if (!this.startupVisible) { return; }
    try {
      this.getUIContext().animateTo({ duration: 320, curve: Curve.EaseOut, onFinish: (): void => this.hideStartup() },
        (): void => { this.startupOpacity = 0; });
    } catch (error) {
      console.warn(`Reveal animation failed: ${(error as Error).message}`);
      this.hideStartup();
    }
    setTimeout((): void => this.hideStartup(), 600);
  }

  build() {
    Stack() {
      if (this.initialized) {
        XComponent({ id: 'notecraft-native', type: XComponentType.SURFACE, libraryname: 'notecraft' })
          .width('100%').height('100%')
          .onLoad((): void => {
            try { this.getUIContext().getFocusController().requestFocus('notecraft-editor'); } catch (e) {}
          })
          .id('notecraft-editor').focusable(true).defaultFocus(true)
      }
      // 隐藏的 IME 锚点
      Text('')
        .id('notecraft-ime-anchor')
        .focusable(true)
        .width(1).height(1)
        .opacity(0)
        .hitTestBehavior(HitTestMode.None)
        .onKeyEvent((event: KeyEvent): boolean => {
          // 锚点持焦期间（输入法绑定中），硬件键盘事件派发到此处。只拦截
          // Backspace(2055)/ForwardDel(2071) 并转发给 native（native 已映射为
          // egui Key::Backspace/Delete）；字符键等其余按键保持系统原路径
          // （return false），避免双输入或改变既有行为。
          if (!this.alive) { return false; }
          let down: boolean = event.type === KeyType.Down;
          if (event.keyCode === 2072 || event.keyCode === 2073) { this.keyCtrl = down; }
          else if (event.keyCode === 2047 || event.keyCode === 2048) { this.keyShift = down; }
          else if (event.keyCode === 2045 || event.keyCode === 2046) { this.keyAlt = down; }
          if (event.keyCode === 2055 || event.keyCode === 2071) {
            native.input(JSON.stringify({
              kind: 'key', code: event.keyCode, action: down ? 0 : 1,
              ctrl: this.keyCtrl, shift: this.keyShift, alt: this.keyAlt, text: ''
            }));
            return true;
          }
          return false;
        })
        .onBlur((): void => {
          // 焦点离开锚点时复位修饰键，避免 Ctrl/Shift/Alt 状态粘住。
          this.keyCtrl = false; this.keyShift = false; this.keyAlt = false;
          if (this.imeAttached) {
            this.imeAttached = false;
            this.imeShown = false;
            console.info('NoteCraft IME anchor blurred, binding reset');
          }
        })
      if (this.startupVisible) {
        Column() {
          Column({ space: 18 }) {
            Image($r('app.media.app_icon')).width(76).height(76).borderRadius(18)
            Text('NoteCraft').fontSize(30).fontWeight(FontWeight.Medium).fontColor('#FFFFFF')
            Row({ space: 10 }) {
              LoadingProgress().width(18).height(18).color('#B8BAC2')
              Text(this.initialized ? '正在启动笔记应用…' : '正在准备文档目录…')
                .fontSize(14).fontColor('#B8BAC2')
            }
          }
        }
        .width('100%').height('100%').justifyContent(FlexAlign.Center)
        .backgroundColor('#1A1A1A').opacity(this.startupOpacity)
        .hitTestBehavior(HitTestMode.Block)
      }
      if (this.failure.length > 0) {
        Column() {
          Text('NoteCraft 原生运行错误').fontSize(20).fontColor('#FFFFFF')
          Text(this.failure).fontSize(14).fontColor('#FFFFFF').margin({ top: 12 })
          if (!this.initialized) {
            Button('重试').onClick((): void => { this.failure = ''; this.initializeHost(this.generation); })
          } else {
            Button('关闭提示').onClick((): void => { this.failure = ''; })
          }
        }.padding(24).backgroundColor('#DD262626').borderRadius(8).width('80%')
      }
    }.width('100%').height('100%').backgroundColor('#1A1A1A')
  }
}