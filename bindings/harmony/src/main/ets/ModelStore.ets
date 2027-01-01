// SPDX-License-Identifier: Apache-2.0
// Immutable generation-versioned local model store for HarmonyOS / OpenHarmony.
import fs from '@ohos.file.fs';
import { Health, Installation } from './TranslationEngine';

interface StoreEntry {
  generation: number;
  health: Health;
}

export type FileVerifier = (fileName: string, fullPath: string) => boolean;

function encodeHex(bytes: Uint8Array): string {
  if (bytes.length !== 32) {
    throw new Error('ModelStore: content key must be exactly 32 bytes');
  }
  const digits = '0123456789abcdef';
  let out = '';
  for (let i = 0; i < 32; i++) {
    const v = bytes[i];
    out += digits.charAt((v >>> 4) & 0x0f);
    out += digits.charAt(v & 0x0f);
  }
  return out;
}

function decodeHex(hex: string): Uint8Array | null {
  if (hex.length !== 64) return null;
  const out = new Uint8Array(32);
  for (let i = 0; i < 32; i++) {
    const byteVal = parseInt(hex.substring(i * 2, i * 2 + 2), 16);
    if (isNaN(byteVal) || byteVal < 0 || byteVal > 255) return null;
    out[i] = byteVal;
  }
  return out;
}

function ensureDir(path: string): void {
  if (!fs.accessSync(path)) {
    fs.mkdirSync(path, true);
  }
}

function removeRecursive(path: string): void {
  if (!fs.accessSync(path)) return;
  const st = fs.lstatSync(path);
  if (st.isDirectory()) {
    const items: string[] = fs.listFileSync(path);
    for (let i = 0; i < items.length; i++) {
      removeRecursive(path + '/' + items[i]);
    }
    fs.rmdirSync(path);
  } else {
    fs.unlinkSync(path);
  }
}

/**
 * Manages immutable, generation-versioned model package directories on disk so
 * `Storage.MAPPED_IMMUTABLE` never observes in-place overwrites or truncation
 * while readers hold active mappings.
 */
export class ModelStore {
  readonly root: string;
  private readonly modelsRoot: string;
  private readonly stagingRoot: string;
  private readonly statePath: string;
  private nextGeneration: number = 1;
  private stagingSeq: number = 0;
  private readonly entries: Map<string, StoreEntry> = new Map<string, StoreEntry>();

  constructor(rootDir: string, pruneStaleOnOpen: boolean = true) {
    this.root = rootDir.endsWith('/') ? rootDir.substring(0, rootDir.length - 1) : rootDir;
    this.modelsRoot = this.root + '/models';
    this.stagingRoot = this.root + '/.staging';
    this.statePath = this.root + '/state.v1';
    ensureDir(this.modelsRoot);
    ensureDir(this.stagingRoot);
    this.loadState();
    if (pruneStaleOnOpen) {
      this.reclaimUnused();
    }
  }

  /** Creates a fresh isolated staging directory for downloading a model package. */
  stagingDirectory(content: Uint8Array): string {
    const hex = encodeHex(content);
    this.stagingSeq += 1;
    const dir = `${this.stagingRoot}/${hex}-${Date.now()}-${this.stagingSeq}`;
    ensureDir(dir);
    return dir;
  }

  /**
   * Validates a staging directory (rejecting symlinks and running optional caller verification),
   * atomically moves it to an immutable generation directory, persists `state.v1`, and returns
   * the resulting `Installation` ready for `TranslationEngine.updateInventory`.
   */
  commit(content: Uint8Array, stagingDir: string, verifyFile?: FileVerifier): Installation {
    const hex = encodeHex(content);
    if (!fs.accessSync(stagingDir) || !fs.lstatSync(stagingDir).isDirectory()) {
      throw new Error(`ModelStore: invalid staging directory ${stagingDir}`);
    }
    const files: string[] = fs.listFileSync(stagingDir);
    if (files.length === 0) {
      throw new Error(`ModelStore: staging directory is empty ${stagingDir}`);
    }
    for (let i = 0; i < files.length; i++) {
      const name = files[i];
      const fullPath = stagingDir + '/' + name;
      const st = fs.lstatSync(fullPath);
      if (st.isSymbolicLink() || !st.isFile()) {
        throw new Error(`ModelStore: symlink or non-regular file rejected: ${name}`);
      }
      if (verifyFile && !verifyFile(name, fullPath)) {
        throw new Error(`ModelStore: file verification failed: ${name}`);
      }
    }

    const gen = this.nextGeneration;
    this.nextGeneration += 1;
    const pkgDir = `${this.modelsRoot}/${hex}`;
    ensureDir(pkgDir);
    const dest = `${pkgDir}/g${gen}`;
    if (fs.accessSync(dest)) {
      removeRecursive(dest);
    }
    fs.renameSync(stagingDir, dest);
    this.entries.set(hex, { generation: gen, health: Health.VERIFIED });
    this.saveState();

    const copy = new Uint8Array(content.length);
    copy.set(content);
    return {
      content: copy,
      directory: dest,
      generation: gen,
      health: Health.VERIFIED,
    };
  }

  /** Persists quarantine status for keys reported in `EngineError.repair`. */
  markCorrupt(repairKeys: Uint8Array[]): void {
    let changed = false;
    for (let i = 0; i < repairKeys.length; i++) {
      const hex = encodeHex(repairKeys[i]);
      const existing = this.entries.get(hex);
      if (existing && existing.health !== Health.CORRUPT) {
        this.entries.set(hex, { generation: existing.generation, health: Health.CORRUPT });
        changed = true;
      }
    }
    if (changed) {
      this.saveState();
    }
  }

  /** Deregisters a package from `state.v1`. Directories remain until `reclaimUnused()`. */
  remove(content: Uint8Array): void {
    const hex = encodeHex(content);
    if (this.entries.delete(hex)) {
      this.saveState();
    }
  }

  /** Returns active installations ready for `TranslationEngine.open` / `updateInventory`. */
  installations(): Installation[] {
    const keys: string[] = Array.from(this.entries.keys()).sort();
    const result: Installation[] = [];
    for (let i = 0; i < keys.length; i++) {
      const hex = keys[i];
      const entry = this.entries.get(hex);
      const content = decodeHex(hex);
      if (!entry || !content) continue;
      result.push({
        content: content,
        directory: `${this.modelsRoot}/${hex}/g${entry.generation}`,
        generation: entry.generation,
        health: entry.health,
      });
    }
    return result;
  }

  /**
   * Deletes orphaned `.staging/` directories and unreferenced generation directories.
   * Call ONLY when no active `TranslationEngine` readers hold superseded generations
   * (e.g. before `open()`, after `unload() == RELEASED`, or after `closeAndWait()`).
   */
  reclaimUnused(): number {
    let removed = 0;
    const staged: string[] = fs.listFileSync(this.stagingRoot);
    for (let i = 0; i < staged.length; i++) {
      removeRecursive(`${this.stagingRoot}/${staged[i]}`);
      removed += 1;
    }
    const pkgs: string[] = fs.listFileSync(this.modelsRoot);
    for (let i = 0; i < pkgs.length; i++) {
      const hex = pkgs[i];
      const pkgDir = `${this.modelsRoot}/${hex}`;
      const entry = this.entries.get(hex);
      const active = entry ? `g${entry.generation}` : '';
      const gens: string[] = fs.listFileSync(pkgDir);
      for (let j = 0; j < gens.length; j++) {
        if (gens[j] !== active) {
          removeRecursive(`${pkgDir}/${gens[j]}`);
          removed += 1;
        }
      }
      if (active.length === 0) {
        removeRecursive(pkgDir);
      }
    }
    return removed;
  }

  private loadState(): void {
    if (!fs.accessSync(this.statePath)) return;
    const raw: string = fs.readTextSync(this.statePath);
    const lines: string[] = raw.split('\n').map((s: string): string => s.trim())
      .filter((s: string): boolean => s.length > 0);
    if (lines.length === 0) return;
    const header: string[] = lines[0].split(' ');
    if (header.length !== 2 || header[0] !== 'v1') {
      throw new Error(`ModelStore: corrupted state header: ${lines[0]}`);
    }
    const parsedNext = parseInt(header[1], 10);
    if (isNaN(parsedNext) || parsedNext < 1) {
      throw new Error(`ModelStore: invalid generation counter: ${lines[0]}`);
    }
    let maxGen = 0;
    for (let i = 1; i < lines.length; i++) {
      const parts: string[] = lines[i].split(' ');
      if (parts.length !== 3 || parts[0].length !== 64 || decodeHex(parts[0]) === null) {
        throw new Error(`ModelStore: corrupted state line: ${lines[i]}`);
      }
      const hex = parts[0];
      const gen = parseInt(parts[1], 10);
      const rawHealth = parseInt(parts[2], 10);
      if (isNaN(gen) || gen < 1 || (rawHealth !== Health.VERIFIED && rawHealth !== Health.CORRUPT)) {
        throw new Error(`ModelStore: invalid entry: ${lines[i]}`);
      }
      const dir = `${this.modelsRoot}/${hex}/g${gen}`;
      if (fs.accessSync(dir)) {
        this.entries.set(hex, { generation: gen, health: rawHealth as Health });
        if (gen > maxGen) maxGen = gen;
      }
    }
    this.nextGeneration = Math.max(parsedNext, maxGen + 1);
  }

  private saveState(): void {
    const keys: string[] = Array.from(this.entries.keys()).sort();
    const lines: string[] = [`v1 ${this.nextGeneration}`];
    for (let i = 0; i < keys.length; i++) {
      const hex = keys[i];
      const entry = this.entries.get(hex);
      if (entry) {
        lines.push(`${hex} ${entry.generation} ${entry.health as number}`);
      }
    }
    const payload = lines.join('\n') + '\n';
    const tmp = `${this.statePath}.tmp`;
    const file = fs.openSync(
      tmp,
      fs.OpenMode.CREATE | fs.OpenMode.WRITE_ONLY | fs.OpenMode.TRUNC
    );
    try {
      fs.writeSync(file.fd, payload);
      fs.fsyncSync(file.fd);
    } finally {
      fs.closeSync(file);
    }
    fs.renameSync(tmp, this.statePath);
  }
}
