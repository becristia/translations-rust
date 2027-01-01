<div align="center">

# translations-rust

**面向移动端的高性能、零第三方核心依赖 Rust 离线机器翻译引擎**

兼容 [Mozilla Translations](https://github.com/mozilla/translations)（Bergamot / Marian INT8）官方模型，内置多模型路由、英转中继（Pivot）、只读 `mmap` 权重与防 `SIGBUS` 模型存储，提供 **Apple (iOS / macOS)**、**Android**、**HarmonyOS** 三端原生 SDK 与接入示例。

[English](README.md) | **简体中文**

[![License](https://img.shields.io/badge/license-Apache--2.0-blue.svg)](LICENSE)
[![Rust](https://img.shields.io/badge/rust-2024%20edition-orange.svg)](Cargo.toml)
[![Core Deps](https://img.shields.io/badge/core%20deps-0%20external-brightgreen.svg)](#架构设计)
[![Platforms](https://img.shields.io/badge/platforms-iOS%20%7C%20macOS%20%7C%20Android%20%7C%20HarmonyOS-informational.svg)](#三端-sdk-快速接入)

</div>

---

## 核心亮点

- **零外部依赖核心**：`translations`、`translations-engine`、`translations-ffi` 三个核心 crate 保持 **0 第三方普通及构建依赖**（自研 SentencePiece Unigram 分词、Unicode 16.0 压缩分句表、ARM64 NEON INT8 / DotProd 推理、SHA-256 校验与只读 `mmap`），完全离线可构建。
- **原生精度对齐**：已通过 Mozilla 官方 **151 个模型**（L5 共 `181,200` 组）与多语言直译 / 英转中继（L2–L4）全量零非预期差异回归。
- **多模型与英转中继引擎（`TranslationEngine`）**：
  - 支持 `mobile.bin` 二进制目录、BCP-47 标签归一化与直译 / 双向英转自动路由；
  - 支持 **Guarded 3× 重复后缀保护**与 **Natural 自然排版**（保留原始间隙、标点与重切边界），并保留 `Mozilla` 原生兼容模式；
  - 内置串行冷加载防惊群、共享只读权重与会话池、内存预算准入、排队任务**亚毫秒级立即取消**、热更新与损坏包隔离修复（`EngineError.repair`）。
- **只读 `mmap` 与低内存策略**：`mappedImmutable` 后端较 `owned` 降低 **73%–84%** 不可回收内存占用，并内置三档设备配置（`lowMemory` / `standard` / `highMemory`）与系统低内存回调映射。
- **开箱即用的三端 SDK + `ModelStore`**：统一提供 Swift 6（`XCFramework`）、Kotlin/JNI（16 KiB 对齐 `AAR`）、ArkTS + C11 N-API（HarmonyOS `HAR`）与防 `SIGBUS` 不可变代次模型存储 `ModelStore`。

---

## 实测性能一览

以下数据均基于真实 Mozilla `base-memory` 模型（中→英 `cjk_retrain_base-memory` + 英→日 `llmaat_finetune10M` 双跳中转 `zh-Hans -> ja-Jpan-JP`）在真机上的实测结果：

| 平台 / 设备 | 后端 | 冷加载 (`zh-ja`) | 热态推理 / 500 ms 字幕流 | 内存收益 / 低内存回收 |
|---|---|---:|---|---|
| **macOS**（Apple Silicon M5） | `mapped` | `32.6 ms`（单模型 `zh-en`） | `P50 17.6 ms`，12 轮持续字幕 **0 积压** | `peak_footprint` **-77.2% ~ -84.5%** |
| **Android 16**（天玑 9200+，Kotlin/JNI APK） | `mappedImmutable` | `74.4 ms`（bench） | 首译 **`19.1 ms`**，12 轮 7,200 句 **0 超期 / 0 丢弃** | `private_dirty` **-76% ~ -81%**；`onTrimMemory(CRITICAL)` 瞬时归还 **55.3 MB PSS**（`Other mmap` `45.6 MB -> 39 KB`） |
| **HarmonyOS 7.0**（`LEM-AL00`，ArkTS/N-API HAP） | `mappedImmutable` | `126.5 ms`（bench） | 500 ms 字幕流 `QOS_DEFAULT` **P50 `52.4 ms` / P95 `63.9 ms`** | `queuedCancel` **`< 1.2 ms`**；`handleMemoryLevel(CRITICAL)` 释放后 **`resident = 0`** |

> 完整基准与兼容性数据见 [三端资源实测表](docs/benchmarks/pivot-resources.csv)、[中转阶段验收](docs/benchmarks/pivot.md)、[兼容性矩阵](docs/compatibility/matrix.csv) 与 [移动端运行策略](docs/mobile-policy.md)。

---

## 架构设计

```text
┌────────────────────────────────────────────────────────────────────────┐
│   Apple Swift 6 SDK      Android Kotlin / JNI     HarmonyOS ArkTS SDK  │
│  (XCFramework + Demo)    (16 KiB AAR + Sample)     (N-API HAR + QoS)   │
│         └─────────────── + 跨端不可变 ModelStore ───────────────┘        │
├────────────────────────────────────────────────────────────────────────┤
│                  crates/translations-ffi (稳定 C ABI)                   │
│               include/translations.h · translations_engine.h           │
├────────────────────────────────────────────────────────────────────────┤
│                  crates/translations-engine (零外部依赖)                 │
│     二进制清单 · 语言归一化 · 直译/中转路由 · 缓存预算 · 取消 · 热更新      │
├────────────────────────────────────────────────────────────────────────┤
│                     crates/translations (零外部依赖)                    │
│   SentencePiece Unigram · 重切与自然排版 · Owned/Mapped · NEON INT8     │
└────────────────────────────────────────────────────────────────────────┘
```

---

## 三端 SDK 快速接入

### 1. Rust

**单模型直译**（完整示例见 [crates/translations/examples/offline.rs](crates/translations/examples/offline.rs)）：

```rust
use translations::{Error, Translator};

fn main() -> Result<(), Error> {
    let mut translator = Translator::from_dir("path/to/es-en")?;
    let out = translator.translate("Hola, mundo.")?;
    assert_eq!(out, "Hi, world.");
    Ok(())
}
```

**多模型中转引擎**（`translations-engine`）：

```rust
use translations_engine::{Cancel, EngineConfig, Inventory, Options, Resolution, TranslationEngine};

let engine = TranslationEngine::open(
    EngineConfig::owned(), // 或在遵循不可变目录契约下使用 unsafe { EngineConfig::mapped() }
    Inventory { catalog: &catalog_bytes, installed },
)?;
if let Resolution::Ready(plan) = engine.resolve(&Options::new("zh-Hans", "ja-Jpan-JP"))? {
    let rows = engine.translate_batch(&plan, &["明天见。后天好吗？"], &Cancel::new())?;
    assert_eq!(rows[0].detail.text, "また明日ね。翌日、いい?");
}
```

---

### 2. Apple（iOS 16+ / macOS 13+，Swift 6）

双 Tab iOS 示例应用（翻译 + 离线模型下载）：[TranslationDemo.swift](bindings/apple/Examples/iOS/TranslationDemo.swift)；macOS 主机自检：[MacCheck](bindings/apple/Examples/MacCheck/main.swift)。

```swift
import Translations

// 1. 先初始化不可变 ModelStore（冷启动自动清理上次残留临时目录）
let store = try ModelStore(root: appSupportURL.appending(path: "models"))

// 2. 按移动端档位打开引擎（iOS 真机锁屏放行前 .standard 默认 .owned，可显式指定 .mappedImmutable）
let engine = try await TranslationEngine.open(
    catalog: catalogData,
    installed: store.installations(),
    profile: .standard
)

// 3. 解析并翻译（自动规划直译或英转中继）
let row = try await engine.translate(text: "明天见。后天好吗？", source: "zh-Hans", target: "ja-Jpan-JP")
print(row.text) // また明日ね。翌日、いい?

// 4. 接入系统内存告警，释放空闲缓存而不中断在途翻译
_ = try await engine.handleMemoryPressure(.critical)
try await engine.closeAndWait()
```

---

### 3. Android（ARM64 / API 24+，Kotlin + JNI）

双 Tab Android 示例应用（翻译 + 离线模型下载）：[MainActivity.kt](bindings/android/sample/MainActivity.kt)。

```kotlin
import org.translationsrust.ModelStore
import org.translationsrust.TranslationEngine

val store = ModelStore(context.noBackupFilesDir.resolve("translations-models"))
val engine = TranslationEngine.open(
    catalog = catalogBytes,
    installed = store.installations(),
    profile = TranslationEngine.MobileProfile.STANDARD // 默认 MAPPED_IMMUTABLE + 256 MiB 自动预算
)

val row = engine.translate("明天见。后天好吗？", source = "zh-Hans", target = "ja-Jpan-JP")
println(row.text) // また明日ね。翌日、いい?

// 在 Activity / Application.onTrimMemory(level) 中接入
override fun onTrimMemory(level: Int) {
    scope.launch { engine.handleTrimMemory(level) }
}
```

---

### 4. HarmonyOS / OpenHarmony（ARM64 / API 12+，ArkTS + N-API）

SDK 入口见 [Index.ets](bindings/harmony/Index.ets) 与 [TranslationEngine.ets](bindings/harmony/src/main/ets/TranslationEngine.ets)；双 Tab ArkUI 示例应用（翻译 + 离线模型下载）：[bindings/harmony/example](bindings/harmony/example/entry/src/main/ets/pages/Index.ets)。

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
  profile: TranslationEngine.STANDARD, // 默认 MAPPED_IMMUTABLE + QOS_DEFAULT
});

const row = await engine.translate({
  text: '明天见。后天好吗？',
  source: 'zh-Hans',
  target: 'ja-Jpan-JP',
});
console.info(row.text); // また明日ね。翌日、いい?

// 在 AbilityStage.onMemoryLevel(level) 中接入
await engine.handleMemoryLevel(MemoryLevel.CRITICAL);
await engine.closeAndWait();
```

---

## 构建、测试与打包

### Rust 核心与单元测试

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace --release
```

### C FFI 与主机联调测试

```sh
# 单模型 C ABI 测试（传入模型目录）
sh tools/check-ffi.sh path/to/es-en

# 多模型引擎 C ABI + Swift 6 主机全套测试（需准备本地模型目录）
sh tools/engine/check-host.sh /path/to/compat-models
```

### 三端 SDK 构建

```sh
# 安装移动端 Rust stdlib 目标切片（首次交叉编译时执行）
sh tools/mobile-std.sh

# Apple: 构建 CTranslations.xcframework + Swift Package、macOS Offline Translate.app 示例，并验证 iOS/macOS
sh bindings/apple/build.sh
sh bindings/apple/build-demo.sh
sh bindings/apple/check.sh

# Android: 构建 16 KiB 对齐 translations.aar + sample-unsigned.apk，并跑主机 JVM -Xcheck:jni
python3 bindings/android/build.py --host-test

# HarmonyOS: 构建 ARM64 libtranslations_ffi.so / libtranslations_ohos.so 并打包 HAR
python3 bindings/harmony/build.py
# 使用 DevEco hvigorw 编译双 Tab 鸿蒙示例应用 HAP
python3 bindings/harmony/build.py --check-example
# 可选：连接鸿蒙真机后使用本地调试签名打包 HAP 实测 ArkTS + N-API + ModelStore
python3 bindings/harmony/build.py --verify-device <HDC_KEY>

# 一键打包三端 SDK + 三个 Demo 发布归档与 SHA256SUMS.txt -> target/release-bundle/v0.1.0/
sh tools/package-release.sh v0.1.0
```

---

## 模型存储与安全契约

使用 `mappedImmutable` 时，权重文件通过只读 `mmap` 映射进进程地址空间。请始终通过内置 `ModelStore`（规范见 [docs/model-store.md](docs/model-store.md)）管理磁盘文件：

1. **冷启动清理**：在 `TranslationEngine.open(...)` 之前初始化 `ModelStore(root, pruneStaleOnOpen = true)`；
2. **原子安装与热更新**：新包写入 `.staging/` -> SHA-256 校验 -> 原子 `rename` 到不可变代次目录 `models/<hex>/g<gen>` -> 调用 `engine.updateInventory(...)`；
3. **安全回收**：仅在 `engine.unload(content)` 返回 `RELEASED` 或 `closeAndWait()` 退出后调用 `store.reclaimUnused()`，严禁覆写或截断在用目录。

---

## 目录结构

| 目录 | 说明 |
|---|---|
| [`crates/translations`](crates/translations) | 核心推理、SentencePiece 分词、重切与排版、Owned/Mapped 模型加载及测试 |
| [`crates/translations-engine`](crates/translations-engine) | 多模型目录解析、路由规划、LRU 缓存、并发预算、热更新及集成测试 |
| [`crates/translations-ffi`](crates/translations-ffi) | 稳定 C ABI（`translations.h` / `translations_engine.h`）与 C 测试 |
| [`crates/translations-cli`](crates/translations-cli) | 命令行翻译与会话示例 |
| [`bindings/apple`](bindings/apple) | Apple Swift 6 SDK（`XCFramework`、`ModelStore`、双 Tab iOS 翻译/下载示例、macOS 自检） |
| [`bindings/android`](bindings/android) | Android ARM64 16 KiB `AAR`、Kotlin/JNI SDK、`ModelStore`、双 Tab 示例 APK 与 Host JNI 测试 |
| [`bindings/harmony`](bindings/harmony) | HarmonyOS ArkTS + C11 N-API `HAR`、`ModelStore`、双 Tab ArkUI 示例应用与真机验证脚本 |
| [`docs/`](docs/) | 架构设计、运行策略、模型存储规范与实测报告 |
| [`tools/`](tools/) | 最小构建与清单编译脚本（`catalog.py`、`mobile-std.sh`、`package-release.sh` 等） |

---

## 深入文档

- [核心推理与架构设计](docs/design.md)
- [SentencePiece 与 Unicode 分词实现](docs/tokenizer.md)
- [多模型中转引擎设计](docs/translation-engine.md)
- [移动端运行策略与三端配置矩阵](docs/mobile-policy.md)
- [宿主不可变模型存储规范（`ModelStore`）](docs/model-store.md)

---

## 许可证与致谢

本项目基于 [Apache License 2.0](LICENSE) 开源；第三方声明与上游许可详见 [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md)。

核心模型格式与推理语义兼容 [Mozilla Translations](https://github.com/mozilla/translations) / Bergamot / Marian 与 SentencePiece，分句规则基于 Unicode 16.0 标准。
