// SPDX-License-Identifier: Apache-2.0
// Controller managing ModelStore, TranslationEngine, and Mozilla CDN gzip downloads.
import { common } from '@kit.AbilityKit';
import { BusinessError, systemDateTime, zlib } from '@kit.BasicServicesKit';
import { http } from '@kit.NetworkKit';
import fs from '@ohos.file.fs';
import fileHash from '@ohos.file.hash';
import util from '@ohos.util';
import {
  CancelToken,
  EngineError,
  EngineRow,
  Health,
  MemoryLevel,
  ModelStore,
  Release,
  Route,
  TranslationEngine,
  TranslationPlan,
} from '@translations/engine';

export interface DownloadFileSpec {
  name: string;
  path: string;
  size: number;
  sha256: string;
}

export interface DownloadModelSpec {
  content: string;
  source: string;
  target: string;
  version: string;
  architecture: string;
  totalBytes: number;
  files: DownloadFileSpec[];
}

interface DownloadsManifest {
  baseUrl: string;
  models: DownloadModelSpec[];
}

export interface LanguageItem {
  code: string;
  name: string;
}

export interface TranslateResultView {
  text: string;
  latencyMs: number;
  routeLabel: string;
}

export interface RouteStatus {
  ready: boolean;
  routeLabel: string;
  missingKeys: string[];
  repairKeys: string[];
  errorMessage: string;
}

export const FEATURED_LANGUAGES: LanguageItem[] = [
  { code: 'zh', name: '中文' },
  { code: 'en', name: 'English' },
  { code: 'ja', name: '日本語' },
  { code: 'ko', name: '한국어' },
  { code: 'es', name: 'Español' },
  { code: 'de', name: 'Deutsch' },
  { code: 'fr', name: 'Français' },
  { code: 'ar', name: 'العربية' },
  { code: 'ru', name: 'Русский' },
  { code: 'pt', name: 'Português' },
  { code: 'it', name: 'Italiano' },
  { code: 'da', name: 'Dansk' },
  { code: 'nl', name: 'Nederlands' },
  { code: 'pl', name: 'Polski' },
  { code: 'tr', name: 'Türkçe' },
  { code: 'vi', name: 'Tiếng Việt' },
];

const EXTRA_LANGUAGES: Record<string, string> = {
  'af': 'Afrikaans',
  'az': 'Azərbaycan',
  'be': 'Беларуская',
  'bg': 'Български',
  'bn': 'বাংলা',
  'bs': 'Bosanski',
  'ca': 'Català',
  'cs': 'Čeština',
  'el': 'Ελληνικά',
  'et': 'Eesti',
  'fa': 'فارسی',
  'fi': 'Suomi',
  'gu': 'ગુજરાતી',
  'he': 'עברית',
  'hi': 'हिन्दी',
  'hr': 'Hrvatski',
  'hu': 'Magyar',
  'id': 'Indonesia',
  'is': 'Íslenska',
  'kn': 'ಕನ್ನಡ',
  'lt': 'Lietuvių',
  'lv': 'Latviešu',
  'ml': 'മലയാളം',
  'mr': 'मराठी',
  'ms': 'Melayu',
  'nb': 'Norsk',
  'nn': 'Nynorsk',
  'ro': 'Română',
  'sk': 'Slovenčina',
  'sl': 'Slovenščina',
  'sq': 'Shqip',
  'sr': 'Српски',
  'sv': 'Svenska',
  'ta': 'தமிழ்',
  'te': 'తెలుగు',
  'th': 'ไทย',
  'uk': 'Українська',
};

export function displayLanguage(code: string): string {
  for (let i = 0; i < FEATURED_LANGUAGES.length; i++) {
    if (FEATURED_LANGUAGES[i].code === code) {
      return FEATURED_LANGUAGES[i].name;
    }
  }
  const extra: string | undefined = EXTRA_LANGUAGES[code];
  return extra !== undefined ? extra : code.toUpperCase();
}

export function samplePhrase(code: string): string {
  if (code === 'zh') return '明天见。今天的会议改到下午三点开始，请准时参加。';
  if (code === 'ja') return 'おはようございます。今日の会議は午後三時に変更になりました。';
  if (code === 'ko') return '안녕하세요. 오프라인 번역 엔진이 네트워크 없이 기기에서 바로 동작합니다.';
  if (code === 'es') return 'Hola, mundo. Esta es una prueba de traducción sin conexión.';
  if (code === 'de') return 'Guten Morgen. Die Offline-Übersetzung funktioniert direkt auf dem Gerät.';
  if (code === 'fr') return 'Bonjour ! La traduction hors ligne fonctionne directement sur votre appareil.';
  if (code === 'ar') return 'مرحبا. يعمل محرك الترجمة الفورية دون اتصال بالإنترنت مباشرة على الجهاز.';
  return 'Good morning! The offline translation engine runs completely on-device without internet.';
}

export function formatBytes(bytes: number): string {
  const mb = bytes / (1024 * 1024);
  if (mb >= 1) return `${mb.toFixed(1)} MB`;
  return `${Math.round(bytes / 1024)} KB`;
}

function bytesToHex(bytes: Uint8Array): string {
  const digits = '0123456789abcdef';
  let out = '';
  for (let i = 0; i < bytes.length; i++) {
    out += digits.charAt((bytes[i] >>> 4) & 0x0f);
    out += digits.charAt(bytes[i] & 0x0f);
  }
  return out;
}

function formatError(err: Object | null | undefined): string {
  if (err === null || err === undefined) return 'Unknown error';
  if (err instanceof Error) {
    return err.message.length > 0 ? err.message : err.name;
  }
  const biz = err as BusinessError;
  if (typeof biz.code === 'number') {
    const msg = typeof biz.message === 'string' && biz.message.length > 0 ? biz.message : '';
    return msg.length > 0 ? `(${biz.code}) ${msg}` : `Error code ${biz.code}`;
  }
  return String(err);
}

function hexToBytes(hex: string): Uint8Array {
  const out = new Uint8Array(hex.length / 2);
  for (let i = 0; i < out.length; i++) {
    out[i] = parseInt(hex.substring(i * 2, i * 2 + 2), 16);
  }
  return out;
}

async function gunzipFile(gzPath: string, outPath: string): Promise<void> {
  const gz: zlib.GZip = zlib.createGZipSync();
  const outFile = fs.openSync(
    outPath,
    fs.OpenMode.CREATE | fs.OpenMode.WRITE_ONLY | fs.OpenMode.TRUNC
  );
  try {
    await gz.gzopen(gzPath, 'rb');
    try {
      const buf = new ArrayBuffer(65536);
      while (true) {
        const n: number = await gz.gzread(buf);
        if (n < 0) {
          throw new Error(`gzread failed (${n})`);
        }
        if (n === 0) break;
        fs.writeSync(outFile.fd, buf, { length: n });
      }
    } finally {
      await gz.gzclose();
    }
  } finally {
    fs.closeSync(outFile.fd);
  }
}

export type StateListener = () => void;

export class AppController {
  private static instance: AppController | null = null;

  static getInstance(): AppController {
    if (AppController.instance === null) {
      AppController.instance = new AppController();
    }
    return AppController.instance;
  }

  private baseUrl: string = '';
  private catalogBytes: Uint8Array = new Uint8Array(0);
  private store: ModelStore | null = null;
  private engine: TranslationEngine | null = null;
  private initPromise: Promise<void> | null = null;

  models: DownloadModelSpec[] = [];
  private modelByHex: Map<string, DownloadModelSpec> = new Map<string, DownloadModelSpec>();
  installedHex: Set<string> = new Set<string>();
  corruptHex: Set<string> = new Set<string>();
  downloadProgress: Map<string, number> = new Map<string, number>();
  private activeHttp: Map<string, http.HttpRequest> = new Map<string, http.HttpRequest>();
  private cancelledDownloads: Set<string> = new Set<string>();
  private activeCancelToken: CancelToken | null = null;

  ready: boolean = false;
  lastMessage: string = '';
  private listeners: Set<StateListener> = new Set<StateListener>();

  subscribe(listener: StateListener): void {
    this.listeners.add(listener);
  }

  unsubscribe(listener: StateListener): void {
    this.listeners.delete(listener);
  }

  private notify(): void {
    this.listeners.forEach((cb: StateListener) => cb());
  }

  bootstrap(context: common.UIAbilityContext): Promise<void> {
    if (this.initPromise !== null) return this.initPromise;
    this.initPromise = this.doBootstrap(context);
    return this.initPromise;
  }

  private async doBootstrap(context: common.UIAbilityContext): Promise<void> {
    try {
      const rm = context.resourceManager;
      this.catalogBytes = rm.getRawFileContentSync('mobile.bin');
      const manifestRaw: Uint8Array = rm.getRawFileContentSync('downloads.json');
      const decoder = util.TextDecoder.create('utf-8');
      const parsed = JSON.parse(decoder.decodeToString(manifestRaw)) as DownloadsManifest;
      this.baseUrl = parsed.baseUrl;
      this.models = parsed.models;
      this.modelByHex.clear();
      for (let i = 0; i < this.models.length; i++) {
        this.modelByHex.set(this.models[i].content, this.models[i]);
      }

      const modelStore = new ModelStore(context.filesDir + '/translations-models', true);
      this.store = modelStore;
      this.syncInstalledSets();

      this.engine = await TranslationEngine.open({
        catalog: this.catalogBytes,
        installed: modelStore.installations(),
        profile: TranslationEngine.STANDARD,
      });
      this.ready = true;
      this.lastMessage = '';
      this.notify();
    } catch (err) {
      this.lastMessage = `Init failed: ${formatError(err as Object)}`;
      this.notify();
    }
  }

  private syncInstalledSets(): void {
    this.installedHex.clear();
    this.corruptHex.clear();
    if (this.store === null) return;
    const list = this.store.installations();
    for (let i = 0; i < list.length; i++) {
      const hex = bytesToHex(list[i].content);
      if (list[i].health === Health.CORRUPT) {
        this.corruptHex.add(hex);
      } else if (list[i].health === Health.VERIFIED) {
        this.installedHex.add(hex);
      }
    }
  }

  installedTotalBytes(): number {
    let total = 0;
    for (let i = 0; i < this.models.length; i++) {
      if (this.installedHex.has(this.models[i].content)) {
        total += this.models[i].totalBytes;
      }
    }
    return total;
  }

  totalBytesForKeys(keys: string[]): number {
    let total = 0;
    for (let i = 0; i < keys.length; i++) {
      const spec = this.modelByHex.get(keys[i]);
      if (spec) total += spec.totalBytes;
    }
    return total;
  }

  async resolveStatus(source: string, target: string): Promise<RouteStatus> {
    if (this.engine === null) {
      return {
        ready: false,
        routeLabel: 'Initializing…',
        missingKeys: [],
        repairKeys: [],
        errorMessage: this.lastMessage,
      };
    }
    try {
      const plan: TranslationPlan = await this.engine.resolve({ source: source, target: target });
      const routeLabel = plan.route === Route.PIVOT
        ? 'Pivot via English · Offline · MMAP'
        : (plan.route === Route.DIRECT ? 'Direct · Offline · MMAP' : 'Same language');
      plan.close();
      return {
        ready: true,
        routeLabel: routeLabel,
        missingKeys: [],
        repairKeys: [],
        errorMessage: '',
      };
    } catch (e) {
      if (e instanceof EngineError && e.code === 26) {
        const missing: string[] = e.missing.map((k: Uint8Array): string => bytesToHex(k));
        return {
          ready: false,
          routeLabel: 'Download required',
          missingKeys: missing,
          repairKeys: [],
          errorMessage: '',
        };
      }
      if (e instanceof EngineError && e.code === 19) {
        if (this.store !== null) {
          this.store.markCorrupt(e.repair);
          this.syncInstalledSets();
          this.notify();
        }
        const repair: string[] = e.repair.map((k: Uint8Array): string => bytesToHex(k));
        return {
          ready: false,
          routeLabel: 'Repair required',
          missingKeys: [],
          repairKeys: repair,
          errorMessage: 'Corrupt model detected. Tap Repair.',
        };
      }
      return {
        ready: false,
        routeLabel: 'Unavailable',
        missingKeys: [],
        repairKeys: [],
        errorMessage: formatError(e as Object),
      };
    }
  }

  async translate(text: string, source: string, target: string): Promise<TranslateResultView> {
    if (this.engine === null) {
      throw new Error('Engine not initialized');
    }
    this.cancelTranslate();
    const cancel = new CancelToken();
    this.activeCancelToken = cancel;
    let plan: TranslationPlan | null = null;
    try {
      plan = await this.engine.resolve({ source: source, target: target });
      const t0 = systemDateTime.getTime(true) / 1000000.0;
      const row: EngineRow = await this.engine.translateWithPlan(text, plan, cancel);
      const elapsed = systemDateTime.getTime(true) / 1000000.0 - t0;
      const routeLabel = plan.route === Route.PIVOT
        ? 'Pivot'
        : (plan.route === Route.DIRECT ? 'Direct' : 'Identity');
      return {
        text: row.text,
        latencyMs: Math.round(elapsed * 10) / 10,
        routeLabel: routeLabel,
      };
    } finally {
      if (plan !== null) plan.close();
      if (this.activeCancelToken === cancel) {
        this.activeCancelToken = null;
      }
      cancel.close();
    }
  }

  cancelTranslate(): void {
    if (this.activeCancelToken !== null) {
      this.activeCancelToken.cancel();
    }
  }

  cancelDownload(hex: string): void {
    this.cancelledDownloads.add(hex);
    const req = this.activeHttp.get(hex);
    if (req) {
      req.destroy();
      this.activeHttp.delete(hex);
    }
    this.downloadProgress.delete(hex);
    this.notify();
  }

  async downloadModel(hex: string): Promise<boolean> {
    const spec = this.modelByHex.get(hex);
    if (!spec || this.store === null || this.engine === null) return false;
    if (this.downloadProgress.has(hex)) return false;

    this.cancelledDownloads.delete(hex);
    this.downloadProgress.set(hex, 1);
    this.lastMessage = '';
    this.notify();

    let stagingDir = '';
    try {
      const contentBytes = hexToBytes(hex);
      stagingDir = this.store.stagingDirectory(contentBytes);
      const totalFiles = Math.max(spec.files.length, 1);

      for (let i = 0; i < spec.files.length; i++) {
        if (this.cancelledDownloads.has(hex)) {
          throw new Error('Cancelled');
        }
        const fileSpec = spec.files[i];
        const gzPath = `${stagingDir}/.${fileSpec.name}.gz`;
        const outPath = `${stagingDir}/${fileSpec.name}`;
        await this.downloadFileStream(hex, `${this.baseUrl}/${fileSpec.path}`, gzPath, i, totalFiles);
        if (this.cancelledDownloads.has(hex)) {
          throw new Error('Cancelled');
        }
        await gunzipFile(gzPath, outPath);
        if (fs.accessSync(gzPath)) {
          fs.unlinkSync(gzPath);
        }
        const actualSha256: string = (await fileHash.hash(outPath, 'sha256')).toLowerCase();
        if (actualSha256 !== fileSpec.sha256.toLowerCase()) {
          throw new Error(`SHA-256 mismatch for ${fileSpec.name}`);
        }
        const pct = Math.min(99, Math.round(((i + 1) * 95) / totalFiles));
        this.downloadProgress.set(hex, pct);
        this.notify();
      }

      if (this.cancelledDownloads.has(hex)) {
        throw new Error('Cancelled');
      }
      this.store.commit(contentBytes, stagingDir);
      stagingDir = '';
      this.syncInstalledSets();
      await this.engine.updateInventory(this.catalogBytes, this.store.installations());
      this.lastMessage = `Installed \u200E\u2066${displayLanguage(spec.source)}\u2069 → \u2066${displayLanguage(spec.target)}\u2069`;
      return true;
    } catch (err) {
      if (stagingDir.length > 0 && fs.accessSync(stagingDir)) {
        this.removeDirQuiet(stagingDir);
      }
      this.lastMessage = this.cancelledDownloads.has(hex)
        ? 'Download cancelled'
        : `Download failed: ${formatError(err as Object)}`;
      return false;
    } finally {
      this.activeHttp.delete(hex);
      this.downloadProgress.delete(hex);
      this.cancelledDownloads.delete(hex);
      this.notify();
    }
  }

  private async downloadFileStream(
    hex: string,
    url: string,
    destPath: string,
    fileIndex: number,
    totalFiles: number
  ): Promise<void> {
    const req = http.createHttp();
    this.activeHttp.set(hex, req);
    const outFile = fs.openSync(
      destPath,
      fs.OpenMode.CREATE | fs.OpenMode.WRITE_ONLY | fs.OpenMode.TRUNC
    );
    let lastPct = -1;
    try {
      req.on('dataReceive', (chunk: ArrayBuffer) => {
        if (chunk.byteLength > 0) {
          fs.writeSync(outFile.fd, chunk);
        }
      });
      req.on('dataReceiveProgress', (info: http.DataReceiveProgressInfo) => {
        if (info.totalSize > 0) {
          const fileRatio = info.receiveSize / info.totalSize;
          const overall = Math.min(95, Math.max(1, Math.round(((fileIndex + fileRatio) / totalFiles) * 95)));
          if (overall !== lastPct && (overall - lastPct >= 3 || overall >= 95)) {
            lastPct = overall;
            this.downloadProgress.set(hex, overall);
            this.notify();
          }
        }
      });
      const opts: http.HttpRequestOptions = {
        method: http.RequestMethod.GET,
        connectTimeout: 20000,
        readTimeout: 600000,
      };
      const code: number = await req.requestInStream(url, opts);
      if (code < 200 || code >= 300) {
        throw new Error(`HTTP ${code}`);
      }
    } finally {
      req.off('dataReceive');
      req.off('dataReceiveProgress');
      req.destroy();
      this.activeHttp.delete(hex);
      fs.closeSync(outFile.fd);
    }
  }

  async deleteModel(hex: string): Promise<void> {
    if (this.store === null || this.engine === null) return;
    try {
      const contentBytes = hexToBytes(hex);
      this.store.remove(contentBytes);
      this.syncInstalledSets();
      await this.engine.updateInventory(this.catalogBytes, this.store.installations());
      const rel: Release = await this.engine.unload(contentBytes);
      if (rel !== Release.DEFERRED) {
        this.store.reclaimUnused();
      }
      this.lastMessage = 'Removed offline model';
      this.notify();
    } catch (err) {
      this.lastMessage = `Delete failed: ${formatError(err as Object)}`;
      this.notify();
    }
  }

  async handleMemoryLevel(level: MemoryLevel): Promise<void> {
    if (this.engine === null) return;
    try {
      const trimmed = await this.engine.handleMemoryLevel(level);
      if (trimmed.deferred === 0 && this.store !== null) {
        this.store.reclaimUnused();
      }
    } catch (_e) {
      // best effort under OS memory pressure
    }
  }

  async reclaimCache(): Promise<void> {
    if (this.engine === null) return;
    try {
      const trimmed = await this.engine.handleMemoryLevel(MemoryLevel.CRITICAL);
      const swept = trimmed.deferred === 0 && this.store !== null ? this.store.reclaimUnused() : 0;
      this.lastMessage = `Freed cache (deferred=${trimmed.deferred}, swept=${swept})`;
      this.notify();
    } catch (err) {
      this.lastMessage = formatError(err as Object);
      this.notify();
    }
  }

  shutdown(): void {
    if (this.engine !== null) {
      const eng = this.engine;
      this.engine = null;
      eng.close();
    }
  }

  private removeDirQuiet(path: string): void {
    try {
      const st = fs.lstatSync(path);
      if (st.isDirectory()) {
        const items: string[] = fs.listFileSync(path);
        for (let i = 0; i < items.length; i++) {
          this.removeDirQuiet(`${path}/${items[i]}`);
        }
        fs.rmdirSync(path);
      } else {
        fs.unlinkSync(path);
      }
    } catch (_e) {
      // ignore cleanup error
    }
  }
}
