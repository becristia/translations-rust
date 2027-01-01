// SPDX-License-Identifier: Apache-2.0
// Official OpenHarmony / HarmonyOS ArkTS wrapper for TranslationEngine.
import native from 'libtranslations_ohos.so';
import {
  NativeEstimate,
  NativeFault,
  NativeInstall,
  NativeInventory,
  NativeLanguageState,
  NativeLeg,
  NativeMemoryStats,
  NativeModelKey,
  NativeModelState,
  NativePlanView,
  NativeRow,
  NativeTrimResult,
} from '../cpp/types/libtranslations_ohos/Index';

export enum Storage {
  OWNED = 1,
  /** Keep every installation immutable and accessible until all readers exit. */
  MAPPED_IMMUTABLE = 2,
}

export enum Tier {
  AUTO = 0,
  FAST = 1,
  BALANCED = 2,
  QUALITY = 3,
}

export enum MatchPolicy {
  PREFER = 0,
  STRICT = 1,
}

export enum Mode {
  GUARDED = 0,
  MOZILLA = 1,
}

export enum Format {
  AUTOMATIC = 0,
  NATURAL = 1,
  FAITHFUL = 2,
}

export enum Route {
  IDENTITY = 0,
  DIRECT = 1,
  PIVOT = 2,
}

export enum Health {
  MISSING = 0,
  VERIFIED = 1,
  CORRUPT = 2,
}

export enum Release {
  NOT_RESIDENT = 0,
  RELEASED = 1,
  DEFERRED = 2,
}

export enum Preload {
  RESIDENT = 0,
  LOADED = 1,
  SKIPPED = 2,
}

export enum RowStatus {
  COMPLETE = 0,
  PARTIAL = 1,
  FAILED = 2,
}

/** Matches OHOS <qos/qos.h> QoS_Level (API 12+). */
export enum QoSLevel {
  BACKGROUND = 0,
  UTILITY = 1,
  DEFAULT = 2,
  USER_INITIATED = 3,
  DEADLINE_REQUEST = 4,
  USER_INTERACTIVE = 5,
}

/** Matches @ohos.app.ability.AbilityConstant.MemoryLevel. */
export enum MemoryLevel {
  MODERATE = 0,
  LOW = 1,
  CRITICAL = 2,
}

export interface Installation {
  content: Uint8Array;
  directory: string;
  generation: number;
  health?: Health;
}

export interface ModelKey {
  source: string;
  target: string;
  version: string;
  content: Uint8Array;
}

export interface Estimate {
  content: Uint8Array;
  resident: number;
  loading: number;
  session: number;
  mappedAllowance?: number;
}

export interface Budget {
  limit: number;
  estimates?: Estimate[];
  autoEstimate?: boolean;
}

export interface MobileProfile {
  readonly storage: Storage;
  readonly budgetLimit: number;
  readonly idleCacheBytes: number;
  readonly capacity: number;
  readonly parallelism: number;
  readonly maxTasks: number;
  readonly qosLevel: QoSLevel;
}

export interface Leg {
  readonly key: ModelKey;
  readonly tier: Tier;
  readonly architecture: number;
  readonly channel: number;
  readonly adjustments: number;
  readonly generation: number;
}

export interface EngineRow {
  readonly status: RowStatus;
  readonly text: string;
  readonly error?: EngineError;
  readonly firstStops: Uint8Array;
  readonly secondStops: Uint8Array;
  readonly skipped: number[];
  readonly rewrapped: number;
}

export interface MemoryStats {
  readonly resident: number;
  readonly inFlight: number;
  readonly loading: number;
  readonly loads: number;
  readonly hits: number;
  readonly generation: number;
  readonly modelEstimate: number;
  readonly mappedBytes: number;
  readonly mappedAllowance: number;
  readonly idleSessions: number;
  readonly requests: number;
  readonly reserved: number;
  readonly results: number;
}

export interface ModelState {
  readonly model: Leg;
  readonly health: Health;
  readonly resident: boolean;
}

export interface LanguageState {
  readonly source: string;
  readonly target: string;
  readonly route: Route;
  readonly installed: boolean;
  readonly resident: boolean;
}

export interface Inventory {
  readonly models: ModelState[];
  readonly languages: LanguageState[];
}

export interface TrimResult {
  readonly released: number;
  readonly deferred: number;
}

export interface OpenOptions {
  catalog: Uint8Array;
  installed: Installation[];
  profile?: MobileProfile;
  storage?: Storage;
  capacity?: number;
  parallelism?: number;
  budget?: Budget;
  idleCacheBytes?: number;
  maxTasks?: number;
  /** Worker thread QoS level (default QOS_DEFAULT; override only after per-SoC validation). */
  qosLevel?: QoSLevel;
}

export interface ResolveOptions {
  source: string;
  target: string;
  tier?: Tier;
  policy?: MatchPolicy;
  allowPivot?: boolean;
  mode?: Mode;
  format?: Format;
  first?: ModelKey;
  second?: ModelKey;
}

export interface TranslateOptions extends ResolveOptions {
  text: string;
  cancel?: CancelToken;
}

function bytesEqual(a: Uint8Array, b: Uint8Array): boolean {
  if (a.length !== b.length) return false;
  for (let i = 0; i < a.length; i++) {
    if (a[i] !== b[i]) return false;
  }
  return true;
}

export class EngineError extends Error {
  readonly code: number;
  readonly stage: number;
  readonly hop: number;
  readonly stop: number;
  readonly input: number;
  readonly segment: number;
  readonly width: number;
  readonly content?: Uint8Array;
  readonly missing: Uint8Array[];
  readonly repair: Uint8Array[];

  constructor(fault: NativeFault) {
    const reason = native.errorMessage(fault.code);
    super(`${reason} (code=${fault.code}, hop=${fault.hop}, input=${fault.input})`);
    this.name = 'EngineError';
    this.code = fault.code;
    this.stage = fault.stage;
    this.hop = fault.hop;
    this.stop = fault.stop;
    this.input = fault.input;
    this.segment = fault.segment;
    this.width = fault.width;
    this.content = fault.content;
    this.missing = fault.missing ?? [];
    const baseRepair: Uint8Array[] = fault.repair ?? [];
    if (fault.code === 19 && fault.content) {
      const targetContent: Uint8Array = fault.content;
      const filtered: Uint8Array[] = baseRepair.filter(
        (k: Uint8Array): boolean => !bytesEqual(k, targetContent)
      );
      this.repair = [targetContent].concat(filtered);
    } else {
      this.repair = baseRepair;
    }
  }
}

function mapError(err: Object): EngineError {
  if (err instanceof EngineError) return err;
  const f = err as NativeFault;
  if (f && typeof f.code === 'number') {
    return new EngineError(f);
  }
  return new EngineError({
    code: 11,
    stage: -1,
    hop: 0,
    stop: 0,
    input: -1,
    segment: -1,
    width: 0,
  });
}

function toNativeInstalls(installs: Installation[]): NativeInstall[] {
  return installs.map((i: Installation): NativeInstall => ({
    content: i.content,
    directory: i.directory,
    generation: i.generation,
    health: i.health ?? Health.VERIFIED,
  }));
}

function toNativeEstimates(estimates: Estimate[] | undefined): NativeEstimate[] {
  if (!estimates) return [];
  return estimates.map((e: Estimate): NativeEstimate => ({
    content: e.content,
    resident: e.resident,
    loading: e.loading,
    session: e.session,
    mappedAllowance: e.mappedAllowance ?? 0,
  }));
}

function toRequiredNativeKey(key: ModelKey): NativeModelKey {
  return {
    source: key.source,
    target: key.target,
    version: key.version,
    content: key.content,
  };
}

function toNativeKey(key?: ModelKey): NativeModelKey | undefined {
  if (!key) return undefined;
  return toRequiredNativeKey(key);
}

function fromNativeLeg(leg: NativeLeg): Leg {
  const key: ModelKey = {
    source: leg.key.source,
    target: leg.key.target,
    version: leg.key.version,
    content: leg.key.content,
  };
  return {
    key: key,
    tier: leg.tier as Tier,
    architecture: leg.architecture,
    channel: leg.channel,
    adjustments: leg.adjustments,
    generation: leg.generation,
  };
}

/** One-shot cooperative cancellation token. Call close() when no longer needed. */
export class CancelToken {
  private handle: bigint;
  private cancelled = false;

  constructor() {
    this.handle = native.cancelCreate();
  }

  get isCancelled(): boolean {
    return this.cancelled;
  }

  cancel(): void {
    this.cancelled = true;
    if (this.handle !== 0n) {
      native.cancelSignal(this.handle);
    }
  }

  /** @internal */
  rawHandle(): bigint {
    return this.handle;
  }

  close(): void {
    if (this.handle !== 0n) {
      const h = this.handle;
      this.handle = 0n;
      native.cancelRelease(h);
    }
  }
}

/** Immutable, engine-bound route plan. Always call close() when discarded. */
export class TranslationPlan {
  readonly route: Route;
  readonly mode: Mode;
  readonly format: Format;
  readonly legs: Leg[];
  readonly repair: Uint8Array[];
  private handle: bigint;

  /** @internal */
  constructor(handle: bigint) {
    this.handle = handle;
    const view: NativePlanView = native.planView(handle);
    this.route = view.route as Route;
    this.mode = view.mode as Mode;
    this.format = view.format as Format;
    this.legs = view.legs.map(fromNativeLeg);
    this.repair = view.repair;
  }

  /** @internal */
  rawHandle(): bigint {
    if (this.handle === 0n) {
      throw new EngineError({
        code: 21, stage: 1, hop: 0, stop: 0, input: -1, segment: -1, width: 0,
      });
    }
    return this.handle;
  }

  close(): void {
    if (this.handle !== 0n) {
      const h = this.handle;
      this.handle = 0n;
      native.planRelease(h);
    }
  }
}

/** Multi-model offline translation engine for HarmonyOS / OpenHarmony. */
export class TranslationEngine {
  /** <= 4 GB RAM or constrained wearables: evict immediately when idle. */
  static readonly LOW_MEMORY: MobileProfile = {
    storage: Storage.OWNED,
    budgetLimit: 160 * 1024 * 1024,
    idleCacheBytes: 0,
    capacity: 2,
    parallelism: 1,
    maxTasks: 2,
    qosLevel: QoSLevel.DEFAULT,
  };
  /** 6-8 GB mainstream HarmonyOS phones: mapped weights with default EAS scheduling. */
  static readonly STANDARD: MobileProfile = {
    storage: Storage.MAPPED_IMMUTABLE,
    budgetLimit: 256 * 1024 * 1024,
    idleCacheBytes: 96 * 1024 * 1024,
    capacity: 4,
    parallelism: 1,
    maxTasks: 4,
    qosLevel: QoSLevel.DEFAULT,
  };
  /** >= 12 GB flagship devices: dual concurrency + 192 MiB idle cache. */
  static readonly HIGH_MEMORY: MobileProfile = {
    storage: Storage.MAPPED_IMMUTABLE,
    budgetLimit: 384 * 1024 * 1024,
    idleCacheBytes: 192 * 1024 * 1024,
    capacity: 6,
    parallelism: 2,
    maxTasks: 6,
    qosLevel: QoSLevel.DEFAULT,
  };

  private handle: bigint;
  private configuredIdleCacheBytes: number | undefined;

  private constructor(handle: bigint, idleCacheBytes?: number) {
    this.handle = handle;
    this.configuredIdleCacheBytes = idleCacheBytes;
  }

  static async open(options: OpenOptions): Promise<TranslationEngine> {
    const profile = options.profile;
    const storage = options.storage ?? profile?.storage ?? Storage.MAPPED_IMMUTABLE;
    const capacity = options.capacity ?? profile?.capacity ?? 4;
    const parallelism = options.parallelism ?? profile?.parallelism ?? 1;
    const qosLevel = options.qosLevel ?? profile?.qosLevel ?? QoSLevel.DEFAULT;
    const budget: Budget | undefined = options.budget ?? (profile ? {
      limit: profile.budgetLimit,
      estimates: [],
      autoEstimate: true,
    } : undefined);
    const budgetMode = budget === undefined ? 0 : (budget.autoEstimate ? 2 : 1);

    let handle: bigint;
    try {
      handle = await native.engineOpen(
        storage,
        budgetMode,
        budget?.limit ?? 0,
        toNativeEstimates(budget?.estimates),
        options.catalog,
        toNativeInstalls(options.installed),
        capacity,
        parallelism,
        qosLevel
      );
    } catch (e) {
      throw mapError(e as Object);
    }

    const idleCache = options.idleCacheBytes ?? profile?.idleCacheBytes;
    const maxTasks = options.maxTasks ?? profile?.maxTasks;
    const engine = new TranslationEngine(handle, idleCache);
    try {
      if (idleCache !== undefined) {
        await engine.setIdleCacheBytes(idleCache);
      }
      if (maxTasks !== undefined) {
        await engine.setMaxTasks(maxTasks);
      }
      return engine;
    } catch (e) {
      engine.close();
      throw mapError(e as Object);
    }
  }

  private requireHandle(): bigint {
    if (this.handle === 0n) {
      throw new EngineError({
        code: 21, stage: 1, hop: 0, stop: 0, input: -1, segment: -1, width: 0,
      });
    }
    return this.handle;
  }

  async updateInventory(catalog: Uint8Array, installed: Installation[]): Promise<void> {
    try {
      await native.engineUpdateInventory(this.requireHandle(), catalog, toNativeInstalls(installed));
    } catch (e) {
      throw mapError(e as Object);
    }
  }

  async updateCosts(estimates: Estimate[]): Promise<void> {
    try {
      await native.engineUpdateCosts(this.requireHandle(), toNativeEstimates(estimates));
    } catch (e) {
      throw mapError(e as Object);
    }
  }

  async setMemoryLimit(bytes: number): Promise<void> {
    try {
      await native.engineSetMemoryLimit(this.requireHandle(), bytes);
    } catch (e) {
      throw mapError(e as Object);
    }
  }

  async setIdleCacheBytes(bytes: number | undefined): Promise<void> {
    try {
      await native.engineSetIdleCache(this.requireHandle(), bytes !== undefined, bytes ?? 0);
      this.configuredIdleCacheBytes = bytes;
    } catch (e) {
      throw mapError(e as Object);
    }
  }

  async setMaxTasks(limit: number | undefined): Promise<void> {
    try {
      await native.engineSetMaxTasks(this.requireHandle(), limit !== undefined, limit ?? 0);
    } catch (e) {
      throw mapError(e as Object);
    }
  }

  /**
   * Map AbilityStage.onMemoryLevel(level) to one-shot cache trimming
   * without cancelling live user translations.
   */
  async handleMemoryLevel(level: MemoryLevel): Promise<TrimResult> {
    const base = this.configuredIdleCacheBytes ?? (64 * 1024 * 1024);
    let target = base;
    if (level === MemoryLevel.CRITICAL) {
      target = 0;
    } else if (level === MemoryLevel.LOW) {
      target = Math.floor(base / 4);
    } else if (level === MemoryLevel.MODERATE) {
      target = Math.floor(base / 2);
    }
    return this.trimMemory(target);
  }

  async resolve(options: ResolveOptions): Promise<TranslationPlan> {
    try {
      const planHandle = await native.engineResolve(
        this.requireHandle(),
        options.source,
        options.target,
        options.tier ?? Tier.AUTO,
        options.policy ?? MatchPolicy.PREFER,
        options.allowPivot ?? true,
        options.mode ?? Mode.GUARDED,
        options.format ?? Format.AUTOMATIC,
        toNativeKey(options.first),
        toNativeKey(options.second)
      );
      return new TranslationPlan(planHandle);
    } catch (e) {
      throw mapError(e as Object);
    }
  }

  async listInventory(): Promise<Inventory> {
    try {
      const raw: NativeInventory = await native.engineList(this.requireHandle());
      return {
        models: raw.models.map((m: NativeModelState): ModelState => ({
          model: fromNativeLeg(m.model),
          health: m.health as Health,
          resident: m.resident,
        })),
        languages: raw.languages.map((l: NativeLanguageState): LanguageState => ({
          source: l.source,
          target: l.target,
          route: l.route as Route,
          installed: l.installed,
          resident: l.resident,
        })),
      };
    } catch (e) {
      throw mapError(e as Object);
    }
  }

  async preload(plan: TranslationPlan, cancel?: CancelToken): Promise<Preload[]> {
    try {
      const states: number[] = await native.enginePreload(
        this.requireHandle(),
        plan.rawHandle(),
        cancel ? cancel.rawHandle() : 0n
      );
      return states.map((s: number): Preload => s as Preload);
    } catch (e) {
      throw mapError(e as Object);
    }
  }

  async translate(options: TranslateOptions): Promise<EngineRow> {
    const plan = await this.resolve(options);
    try {
      return await this.translateWithPlan(options.text, plan, options.cancel);
    } finally {
      plan.close();
    }
  }

  async translateWithPlan(
    text: string,
    plan: TranslationPlan,
    cancel?: CancelToken
  ): Promise<EngineRow> {
    const rows = await this.translateBatch([text], plan, cancel);
    return rows[0];
  }

  async translateDetailed(
    text: string,
    plan: TranslationPlan,
    cancel?: CancelToken
  ): Promise<EngineRow> {
    const rows = await this.translateBatchDetailed([text], plan, cancel);
    return rows[0];
  }

  async translateBatch(
    texts: string[],
    plan: TranslationPlan,
    cancel?: CancelToken
  ): Promise<EngineRow[]> {
    return this.runBatch(texts, plan, false, cancel);
  }

  async translateBatchDetailed(
    texts: string[],
    plan: TranslationPlan,
    cancel?: CancelToken
  ): Promise<EngineRow[]> {
    return this.runBatch(texts, plan, true, cancel);
  }

  private async runBatch(
    texts: string[],
    plan: TranslationPlan,
    detailed: boolean,
    cancel?: CancelToken
  ): Promise<EngineRow[]> {
    try {
      const raw: NativeRow[] = await native.engineTranslateBatch(
        this.requireHandle(),
        plan.rawHandle(),
        cancel ? cancel.rawHandle() : 0n,
        texts,
        detailed
      );
      return raw.map((r: NativeRow): EngineRow => ({
        status: r.status as RowStatus,
        text: r.text,
        error: r.fault ? new EngineError(r.fault) : undefined,
        firstStops: r.firstStops,
        secondStops: r.secondStops,
        skipped: r.skipped,
        rewrapped: r.rewrapped,
      }));
    } catch (e) {
      throw mapError(e as Object);
    }
  }

  async unload(content: Uint8Array): Promise<Release> {
    try {
      const state = await native.engineUnload(this.requireHandle(), content);
      return state as Release;
    } catch (e) {
      throw mapError(e as Object);
    }
  }

  async trimMemory(target: number): Promise<TrimResult> {
    try {
      const res: NativeTrimResult = await native.engineTrimMemory(this.requireHandle(), target);
      return { released: res.released, deferred: res.deferred };
    } catch (e) {
      throw mapError(e as Object);
    }
  }

  async invalidateCorrupt(content: Uint8Array): Promise<void> {
    try {
      await native.engineInvalidateCorrupt(this.requireHandle(), content);
    } catch (e) {
      throw mapError(e as Object);
    }
  }

  async invalidateRevoke(key: ModelKey): Promise<void> {
    try {
      await native.engineInvalidateRevoke(this.requireHandle(), toRequiredNativeKey(key));
    } catch (e) {
      throw mapError(e as Object);
    }
  }

  async memoryStats(): Promise<MemoryStats> {
    try {
      const s: NativeMemoryStats = await native.engineMemoryStats(this.requireHandle());
      const out: MemoryStats = {
        resident: s.resident,
        inFlight: s.inFlight,
        loading: s.loading,
        loads: s.loads,
        hits: s.hits,
        generation: s.generation,
        modelEstimate: s.modelEstimate,
        mappedBytes: s.mappedBytes,
        mappedAllowance: s.mappedAllowance,
        idleSessions: s.idleSessions,
        requests: s.requests,
        reserved: s.reserved,
        results: s.results,
      };
      return out;
    } catch (e) {
      throw mapError(e as Object);
    }
  }

  /** Close admission immediately and release native ownership when in-flight jobs finish. */
  close(): void {
    if (this.handle !== 0n) {
      const h = this.handle;
      this.handle = 0n;
      native.engineRelease(h);
    }
  }

  /** Close admission, await all readers/unmaps off the UI thread, then release handle. */
  async closeAndWait(): Promise<void> {
    if (this.handle === 0n) return;
    const h = this.handle;
    try {
      await native.engineCloseAndWait(h);
    } finally {
      if (this.handle === h) {
        this.handle = 0n;
        native.engineRelease(h);
      }
    }
  }
}
