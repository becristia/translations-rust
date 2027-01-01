<div align="center">

# translations-rust

**High-performance, zero-dependency Rust offline neural machine translation engine for mobile CPUs**

Compatible with official [Mozilla Translations](https://github.com/mozilla/translations) (Bergamot / Marian INT8) models, featuring multi-model routing, English-pivot translation, read-only `mmap` weights, `SIGBUS`-safe model storage, and native SDKs for **Apple (iOS / macOS)**, **Android**, and **HarmonyOS**.

**English** | [简体中文](README.zh-CN.md)

[![License](https://img.shields.io/badge/license-Apache--2.0-blue.svg)](LICENSE)
[![Rust](https://img.shields.io/badge/rust-2024%20edition-orange.svg)](Cargo.toml)
[![Core Deps](https://img.shields.io/badge/core%20deps-0%20external-brightgreen.svg)](#architecture)
[![Platforms](https://img.shields.io/badge/platforms-iOS%20%7C%20macOS%20%7C%20Android%20%7C%20HarmonyOS-informational.svg)](#quick-start)

</div>

---

## Highlights

- **Zero External Core Dependencies**: `translations`, `translations-engine`, and `translations-ffi` have **0 third-party normal or build dependencies** — built-in SentencePiece Unigram tokenizer, Unicode 16.0 sentence splitter table, ARM64 NEON INT8 / DotProd kernels, SHA-256 verification, and read-only `mmap`, 100% offline buildable.
- **Mozilla-Aligned Accuracy**: Verified against official Mozilla Translations across **151 models** (L5 `181,200` groups) and direct/pivot multilingual suites (L2–L4) with **0 unexpected differences**.
- **Production Multi-Model Engine (`TranslationEngine`)**:
  - Compact binary catalog (`mobile.bin`), BCP-47 tag normalization, and automatic direct / two-hop English-pivot route planning;
  - **Guarded 3× repetition-suffix protection** and **Natural formatting** (preserving whitespace gaps, punctuation, and safe rewrap boundaries), plus legacy `Mozilla` 2× faithful mode;
  - Serialized cold loading (anti-thundering-herd), shared read-only weights & session pools, memory budget admission, **sub-millisecond queued cancellation**, atomic hot updates, and corrupt package quarantine (`EngineError.repair`).
- **Read-Only `mmap` & Mobile Memory Policy**: `mappedImmutable` cuts non-reclaimable dirty memory by **73%–84%** over `owned`, paired with `lowMemory` / `standard` / `highMemory` device profiles and unified OS memory-pressure handlers.
- **Ready-to-Ship Mobile SDKs + `ModelStore`**: Official Swift 6 (`XCFramework`), Kotlin/JNI (16 KiB page-aligned `AAR`), and ArkTS + C11 N-API (HarmonyOS `HAR`) bindings with generation-versioned `ModelStore` to eliminate `SIGBUS` during hot updates.

---

## Benchmarks at a Glance

Measured on real hardware with official Mozilla `base-memory` models (`zh-en` `cjk_retrain_base-memory` + `en-ja` `llmaat_finetune10M`, two-hop pivot `zh-Hans -> ja-Jpan-JP`):

| Platform / Device | Storage | Cold Load (`zh-ja`) | Hot Inference / 500 ms Subtitle Stream | Memory Footprint / Trim Recovery |
|---|---|---:|---|---|
| **macOS** (Apple Silicon M5) | `mapped` | `32.6 ms` (single `zh-en`) | `P50 17.6 ms`; 12 streaming rounds, **0 backlog** | `peak_footprint` **-77.2% to -84.5%** |
| **Android 16** (Dimensity 9200+, Kotlin/JNI APK) | `mappedImmutable` | `74.4 ms` (bench) | First translate **`19.1 ms`**; 12 rounds (7,200 sentences), **0 overdue / 0 drops** | `private_dirty` **-76% to -81%**; `onTrimMemory(CRITICAL)` frees **55.3 MB PSS** (`Other mmap` `45.6 MB -> 39 KB`) |
| **HarmonyOS 7.0** (`LEM-AL00`, ArkTS/N-API HAP) | `mappedImmutable` | `126.5 ms` (bench) | 500 ms stream (`QOS_DEFAULT`): **P50 `52.4 ms` / P95 `63.9 ms`** | `queuedCancel` **`< 1.2 ms`**; `handleMemoryLevel(CRITICAL)` drains to **`resident = 0`** |

> Full benchmark tables and compatibility matrices: [pivot-resources.csv](docs/benchmarks/pivot-resources.csv), [pivot.md](docs/benchmarks/pivot.md), [matrix.csv](docs/compatibility/matrix.csv), and [mobile-policy.md](docs/mobile-policy.md).

---

## Architecture

```text
┌────────────────────────────────────────────────────────────────────────┐
│   Apple Swift 6 SDK      Android Kotlin / JNI     HarmonyOS ArkTS SDK  │
│  (XCFramework + Demo)    (16 KiB AAR + Sample)     (N-API HAR + QoS)   │
│         └─────────────── + Immutable ModelStore ───────────────┘       │
├────────────────────────────────────────────────────────────────────────┤
│                 crates/translations-ffi (Stable C ABI)                 │
│               include/translations.h · translations_engine.h           │
├────────────────────────────────────────────────────────────────────────┤
│              crates/translations-engine (0 External Deps)              │
│   Binary Catalog · Tag Routing · LRU Cache · Budget · Cancel · Reload  │
├────────────────────────────────────────────────────────────────────────┤
│                  crates/translations (0 External Deps)                 │
│   SentencePiece Unigram · Rewrap & Format · Owned/Mapped · NEON INT8   │
└────────────────────────────────────────────────────────────────────────┘
```

---

## Quick Start

### 1. Rust

**Single-model direct translation** (full example: [crates/translations/examples/offline.rs](crates/translations/examples/offline.rs)):

```rust
use translations::{Error, Translator};

fn main() -> Result<(), Error> {
    let mut translator = Translator::from_dir("path/to/es-en")?;
    let out = translator.translate("Hola, mundo.")?;
    assert_eq!(out, "Hi, world.");
    Ok(())
}
```

**Multi-model pivot engine** (`translations-engine`):

```rust
use translations_engine::{Cancel, EngineConfig, Inventory, Options, Resolution, TranslationEngine};

let engine = TranslationEngine::open(
    EngineConfig::owned(), // or unsafe { EngineConfig::mapped() } with immutable directories
    Inventory { catalog: &catalog_bytes, installed },
)?;
if let Resolution::Ready(plan) = engine.resolve(&Options::new("zh-Hans", "ja-Jpan-JP"))? {
    let rows = engine.translate_batch(&plan, &["明天见。后天好吗？"], &Cancel::new())?;
    assert_eq!(rows[0].detail.text, "また明日ね。翌日、いい?");
}
```

---

### 2. Apple (iOS 16+ / macOS 13+, Swift 6)

Two-tab iOS example app (Translate + Offline Model Downloads): [TranslationDemo.swift](bindings/apple/Examples/iOS/TranslationDemo.swift); macOS host check: [MacCheck](bindings/apple/Examples/MacCheck/main.swift).

```swift
import Translations

// 1. Open immutable ModelStore before TranslationEngine (auto-prunes stale staging dirs)
let store = try ModelStore(root: appSupportURL.appending(path: "models"))

// 2. Open engine with a mobile profile (.standard uses .owned on iOS until physical lock-screen sign-off)
let engine = try await TranslationEngine.open(
    catalog: catalogData,
    installed: store.installations(),
    profile: .standard
)

// 3. Resolve & translate (direct or English-pivot automatically)
let row = try await engine.translate(text: "明天见。后天好吗？", source: "zh-Hans", target: "ja-Jpan-JP")
print(row.text) // また明日ね。翌日、いい?

// 4. Wire OS memory pressure callbacks without cancelling active user translations
_ = try await engine.handleMemoryPressure(.critical)
try await engine.closeAndWait()
```

---

### 3. Android (ARM64 / API 24+, Kotlin + JNI)

Two-tab Android example app (Translate + Offline Model Downloads): [MainActivity.kt](bindings/android/sample/MainActivity.kt).

```kotlin
import org.translationsrust.ModelStore
import org.translationsrust.TranslationEngine

val store = ModelStore(context.noBackupFilesDir.resolve("translations-models"))
val engine = TranslationEngine.open(
    catalog = catalogBytes,
    installed = store.installations(),
    profile = TranslationEngine.MobileProfile.STANDARD // MAPPED_IMMUTABLE + 256 MiB auto budget
)

val row = engine.translate("明天见。后天好吗？", source = "zh-Hans", target = "ja-Jpan-JP")
println(row.text) // また明日ね。翌日、いい?

// Forward Android ComponentCallbacks2.onTrimMemory(level)
override fun onTrimMemory(level: Int) {
    scope.launch { engine.handleTrimMemory(level) }
}
```

---

### 4. HarmonyOS / OpenHarmony (ARM64 / API 12+, ArkTS + N-API)

SDK entry point: [Index.ets](bindings/harmony/Index.ets) and [TranslationEngine.ets](bindings/harmony/src/main/ets/TranslationEngine.ets); two-tab ArkUI example app (Translate + Offline Model Downloads): [bindings/harmony/example](bindings/harmony/example/entry/src/main/ets/pages/Index.ets).

```ts
import {
  MemoryLevel,
  ModelStore,
  TranslationEngine,
} from '@translations/engine';

const store = new ModelStore(this.context.filesDir + '/translations-models');
const engine = await TranslationEngine.open({
  catalog: catalogBytes,
  installed: store.installations(),
  profile: TranslationEngine.STANDARD, // MAPPED_IMMUTABLE + QOS_DEFAULT
});

const row = await engine.translate({
  text: '明天见。后天好吗？',
  source: 'zh-Hans',
  target: 'ja-Jpan-JP',
});
console.info(row.text); // また明日ね。翌日、いい?

// Forward AbilityStage.onMemoryLevel(level)
await engine.handleMemoryLevel(MemoryLevel.CRITICAL);
await engine.closeAndWait();
```

---

## Building, Testing & Packaging

### Rust Core & Unit / Integration Tests

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace --release
```

### C FFI & Host Verification

```sh
# Single-model C ABI check (pass a local model directory)
sh tools/check-ffi.sh path/to/es-en

# Multi-model engine C ABI + Swift 6 host suite (pass local compat models dir)
sh tools/engine/check-host.sh /path/to/compat-models
```

### Mobile SDK Builds

```sh
# Install mobile rust-std slices for cross-compilation (one-time)
sh tools/mobile-std.sh

# Apple: build CTranslations.xcframework + Swift Package, macOS Offline Translate.app demo, and verify iOS/macOS
sh bindings/apple/build.sh
sh bindings/apple/build-demo.sh
sh bindings/apple/check.sh

# Android: build 16 KiB aligned translations.aar + sample-unsigned.apk + host JVM -Xcheck:jni
python3 bindings/android/build.py --host-test

# HarmonyOS: build ARM64 libtranslations_ffi.so / libtranslations_ohos.so & stage HAR
python3 bindings/harmony/build.py
# Compile the two-tab HarmonyOS example app HAP via DevEco hvigorw
python3 bindings/harmony/build.py --check-example
# Optional: package a locally signed debug HAP and run ArkTS + N-API + ModelStore on device
python3 bindings/harmony/build.py --verify-device <HDC_KEY>

# Assemble all 6 release artifacts (3 SDKs + 3 Demos) + SHA256SUMS.txt -> target/release-bundle/v0.1.0/
sh tools/package-release.sh v0.1.0
```

---

## Immutable Model Storage Contract

When `mappedImmutable` is enabled, weight files are memory-mapped directly from disk. Always manage local packages via the built-in `ModelStore` (specification: [docs/model-store.md](docs/model-store.md)):

1. **Boot-Time Sweep**: Open `ModelStore(root, pruneStaleOnOpen = true)` **before** `TranslationEngine.open(...)` so crashed staging directories and superseded generations are cleaned with zero live mappings.
2. **Atomic Generation Install**: Download into `.staging/` -> verify SHA-256 -> atomically `rename` to immutable `models/<hex>/g<gen>` -> call `engine.updateInventory(...)`.
3. **Deferred Reclamation**: Never overwrite or truncate active directories in place. Call `store.reclaimUnused()` only after `engine.unload(content)` returns `RELEASED` or `engine.closeAndWait()` completes.

---

## Repository Layout

| Path | Description |
|---|---|
| [`crates/translations`](crates/translations) | Core inference, SentencePiece tokenizer, rewrap/formatting, Owned/Mapped loader & tests |
| [`crates/translations-engine`](crates/translations-engine) | Binary catalog, route planning, LRU cache, memory budgeting, hot updates & integration tests |
| [`crates/translations-ffi`](crates/translations-ffi) | Stable C ABI (`translations.h` / `translations_engine.h`) and C host tests |
| [`crates/translations-cli`](crates/translations-cli) | CLI translator and session examples |
| [`bindings/apple`](bindings/apple) | Apple Swift 6 SDK (`XCFramework`, `ModelStore`, 2-tab iOS Translate & Download app, macOS check) |
| [`bindings/android`](bindings/android) | Android ARM64 16 KiB `AAR`, Kotlin/JNI SDK, `ModelStore`, 2-tab Sample APK & Host JNI tests |
| [`bindings/harmony`](bindings/harmony) | HarmonyOS ArkTS + C11 N-API `HAR`, `ModelStore`, 2-tab ArkUI example app & device verification |
| [`docs/`](docs/) | Architecture, runtime policy, storage contract & benchmark records |
| [`tools/`](tools/) | Minimal build, catalog compiler (`catalog.py`), FFI host checks & release packager |

---

## Documentation

- [Core Inference & Architecture Design (zh-CN)](docs/design.md)
- [SentencePiece & Unicode 16.0 Tokenizer (zh-CN)](docs/tokenizer.md)
- [Multi-Model Pivot Engine Design (zh-CN)](docs/translation-engine.md)
- [Mobile Runtime Policy & SDK Matrix (zh-CN)](docs/mobile-policy.md)
- [Host Immutable Model Store Specification (zh-CN)](docs/model-store.md)

---

## License & Acknowledgments

Licensed under the [Apache License 2.0](LICENSE). Third-party attributions and upstream license notices are listed in [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md).

Model formats and inference semantics are compatible with [Mozilla Translations](https://github.com/mozilla/translations) / Bergamot / Marian and SentencePiece; sentence segmentation follows Unicode 16.0.
