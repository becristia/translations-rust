export interface NativeFault {
  code: number;
  stage: number;
  hop: number;
  stop: number;
  input: number;
  segment: number;
  width: number;
  content?: Uint8Array;
  missing?: Uint8Array[];
  repair?: Uint8Array[];
}

export interface NativeInstall {
  content: Uint8Array;
  directory: string;
  generation: number;
  health: number;
}

export interface NativeEstimate {
  content: Uint8Array;
  resident: number;
  loading: number;
  session: number;
  mappedAllowance: number;
}

export interface NativeModelKey {
  source: string;
  target: string;
  version: string;
  content: Uint8Array;
}

export interface NativeLeg {
  key: NativeModelKey;
  tier: number;
  architecture: number;
  channel: number;
  adjustments: number;
  generation: number;
}

export interface NativePlanView {
  route: number;
  mode: number;
  format: number;
  legs: NativeLeg[];
  repair: Uint8Array[];
}

export interface NativeRow {
  status: number;
  text: string;
  fault?: NativeFault;
  firstStops: Uint8Array;
  secondStops: Uint8Array;
  skipped: number[];
  rewrapped: number;
}

export interface NativeMemoryStats {
  resident: number;
  inFlight: number;
  loading: number;
  loads: number;
  hits: number;
  generation: number;
  modelEstimate: number;
  mappedBytes: number;
  mappedAllowance: number;
  idleSessions: number;
  requests: number;
  reserved: number;
  results: number;
}

export interface NativeModelState {
  model: NativeLeg;
  health: number;
  resident: boolean;
}

export interface NativeLanguageState {
  source: string;
  target: string;
  route: number;
  installed: boolean;
  resident: boolean;
}

export interface NativeInventory {
  models: NativeModelState[];
  languages: NativeLanguageState[];
}

export interface NativeTrimResult {
  released: number;
  deferred: number;
}

export const abiVersion: () => number;
export const errorMessage: (status: number) => string;

export const cancelCreate: () => bigint;
export const cancelSignal: (handle: bigint) => void;
export const cancelRelease: (handle: bigint) => void;

export const engineOpen: (
  storage: number,
  budgetMode: number,
  limit: number,
  estimates: NativeEstimate[],
  catalog: Uint8Array,
  installs: NativeInstall[],
  capacity: number,
  parallelism: number,
  qosLevel: number
) => Promise<bigint>;

export const engineUpdateInventory: (
  engine: bigint,
  catalog: Uint8Array,
  installs: NativeInstall[]
) => Promise<void>;

export const engineUpdateCosts: (
  engine: bigint,
  estimates: NativeEstimate[]
) => Promise<void>;

export const engineSetMemoryLimit: (engine: bigint, limit: number) => Promise<void>;
export const engineSetIdleCache: (engine: bigint, enabled: boolean, bytes: number) => Promise<void>;
export const engineSetMaxTasks: (engine: bigint, enabled: boolean, limit: number) => Promise<void>;

export const engineResolve: (
  engine: bigint,
  source: string,
  target: string,
  tier: number,
  policy: number,
  allowPivot: boolean,
  mode: number,
  format: number,
  first?: NativeModelKey,
  second?: NativeModelKey
) => Promise<bigint>;

export const planView: (plan: bigint) => NativePlanView;
export const planRelease: (plan: bigint) => void;

export const enginePreload: (
  engine: bigint,
  plan: bigint,
  cancel: bigint
) => Promise<number[]>;

export const engineTranslateBatch: (
  engine: bigint,
  plan: bigint,
  cancel: bigint,
  texts: string[],
  detailed: boolean
) => Promise<NativeRow[]>;

export const engineList: (engine: bigint) => Promise<NativeInventory>;
export const engineUnload: (engine: bigint, content: Uint8Array) => Promise<number>;
export const engineTrimMemory: (engine: bigint, target: number) => Promise<NativeTrimResult>;
export const engineInvalidateCorrupt: (engine: bigint, content: Uint8Array) => Promise<void>;
export const engineInvalidateRevoke: (engine: bigint, key: NativeModelKey) => Promise<void>;
export const engineMemoryStats: (engine: bigint) => Promise<NativeMemoryStats>;
export const engineClose: (engine: bigint) => void;
export const engineCloseAndWait: (engine: bigint) => Promise<void>;
export const engineRelease: (engine: bigint) => void;
