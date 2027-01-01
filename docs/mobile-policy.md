# 移动端运行策略与三端 SDK 交付规范

本文档结合 `44df8da` 在 Mac、Android（天玑 9200+ / Android 16）和 HarmonyOS（LEM-AL00 / OpenHarmony 7.0）的真实设备实测数据，定义 `TranslationEngine` 在移动端的默认配置档位、系统低内存回调映射、存储后端放行条件以及三端 SDK 交付标准。

> **设计依据**：[离线翻译引擎设计](translation-engine.md#5-内存与并发)、[阶段验收记录](benchmarks/pivot.md)、[三端资源实测表](benchmarks/pivot-resources.csv)。

---

## 1. 设备档位与默认配置矩阵

宿主可按设备物理内存与产品形态直接选用以下三档预设（Rust 侧可通过 `EngineConfig::with_auto_budget` + `set_idle_cache_bytes` + `set_max_tasks` 组合，Apple / Android / HarmonyOS SDK 均提供对应 `MobileProfile` 预设与显式覆盖能力）：

| 档位 (`MobileProfile`) | 适用设备 | 默认存储后端 | 内存预算上限 (`autoEstimate=true`) | 空闲缓存上限 (`idleCacheBytes`) | 并发 / 队列容量 (`parallelism / capacity`) | 引擎最大在途任务 (`maxTasks`) |
|---|---|---|---:|---:|---|---:|
| **`lowMemory`** | ≤ 4 GB 手机、低端设备、智能眼镜 | `owned`（验证通过后可显式切 `mapped`） | **160 MiB** | **0**（空闲即淘汰，`preload` 跳过冷加载） | `1 / 2` | `2` |
| **`standard`**（手机默认） | 6–8 GB 主流 Android / iOS / 鸿蒙手机 | Android / OHOS：`mappedImmutable`；iOS：真机锁屏/后台放行前默认 `owned`，放行后切 `mappedImmutable` | **256 MiB** | **96 MiB** | `1 / 4` | `4` |
| **`highMemory`** | ≥ 12 GB 旗舰手机、平板、macOS | `mappedImmutable` | **384 MiB** | **192 MiB** | `2 / 6` | `6` |

### 实测数据支撑

1. **双模型常驻可行性（无需低内存分阶段加载器）**：
   - Android 12 轮全量持续字幕（6 条路线 × 2 后端，共 7,200 句）压力峰值 RSS 为 **107.5–138.9 MiB**，全部 **0 超期 / 0 积压 / 0 丢弃**。
   - `standard`（256 MiB）和 `highMemory`（384 MiB）均可稳定双模型常驻；`lowMemory`（160 MiB）通过 `idleCacheBytes = 0` 与 `parallelism = 1` 保证任意时刻最多服务 1 组活跃任务，空闲立即归还内存。
2. **`mappedImmutable` 实测收益（`44df8da`）**：
   - **冷加载**：Android `mapped` 比 `owned` 快 **37%–48%**（`zh-ja` 74.4 ms vs 126.8 ms，`es-de` 41.1 ms vs 79.6 ms）；HarmonyOS `mapped` 比 `owned` 快 **14%–15%**（126.5 ms vs 147.8 ms）。
   - **不可回收脏页**：Android 热态 `private_dirty` 从 **75.3–106.6 MiB** 降至 **15.1–22.9 MiB（降幅 76%–81%）**；58–74 MiB 权重页为干净文件页，系统内存压力回收后可在 **16.5–26.3 ms** 内无感恢复（0 次磁盘主缺页）。
   - **安全与回退**：打开文件使用 `O_NOFOLLOW | O_NONBLOCK` 防符号链接与管道阻塞；映射建立失败（`LoadError::MapEstablish`）自动经预算重检回退至 `Owned`；安装目录须遵循**不可变绝对路径 + 递增代次 + `closeAndWait()` 退出后再清理旧目录**契约。
   - **iOS 放行门禁**：iOS `mappedImmutable` 须确认模型文件采用 `NSFileProtectionCompleteUntilFirstUserAuthentication`（禁止 `NSFileProtectionComplete` 导致锁屏后内核吊销映射页触发 `SIGBUS`），并完成真机锁屏/后台 30 秒恢复验证后方可设为默认。

---

## 2. 系统低内存告警映射规则

宿主必须将平台系统内存回调接入 `TranslationEngine`，规则统一如下（仅释放空闲资源、取消预热并将活跃模型标记为延迟释放，**绝不中断正在进行的有效翻译**）：

| 平台 | 系统回调 / 级别 | SDK 动作 | 说明 |
|---|---|---|---|
| **iOS** | `DispatchSourceMemoryPressure.warning` | `trimMemory(idleCacheBytes / 2)` | 温和收缩空闲缓存与多余会话池 |
| **iOS** | `UIApplication.didReceiveMemoryWarningNotification` / `.critical` | `trimMemory(0)` | 取消预热、清空全部空闲模型与会话，活跃模型标记退出后释放 |
| **Android** | `TRIM_MEMORY_UI_HIDDEN (20)` / `TRIM_MEMORY_RUNNING_MODERATE (5)` | `trimMemory(idleCacheBytes / 2)` | 退到后台或轻度紧张时折半保留缓存 |
| **Android** | `TRIM_MEMORY_RUNNING_LOW (10)` / `TRIM_MEMORY_BACKGROUND (40)` | `trimMemory(idleCacheBytes / 4)` | 中度压力收缩至四分之一 |
| **Android** | `TRIM_MEMORY_RUNNING_CRITICAL (15)` / `MODERATE (60)` / `COMPLETE (80)` | `trimMemory(0)` | 重度压力排空全部空闲资源 |
| **HarmonyOS** | `MemoryLevel.MEMORY_LEVEL_MODERATE (0)` | `trimMemory(idleCacheBytes / 2)` | 轻度告警折半收缩 |
| **HarmonyOS** | `MemoryLevel.MEMORY_LEVEL_LOW (1)` | `trimMemory(idleCacheBytes / 4)` | 中度告警收缩至四分之一 |
| **HarmonyOS** | `MemoryLevel.MEMORY_LEVEL_CRITICAL (2)` | `trimMemory(0)` | 重度告警立即排空 |

各端 SDK 已内置对应便捷方法：
- **Apple Swift**：`TranslationEngine.MobileProfile`、`TranslationEngine.open(catalog:installed:profile:...)`、`engine.handleMemoryPressure(_:)`
- **Android Kotlin**：`TranslationEngine.MobileProfile`、`TranslationEngine.open(catalog, installed, profile)`、`engine.handleTrimMemory(level)`
- **HarmonyOS ArkTS**：`MobileProfile`、`TranslationEngine.open({ catalog, installed, profile })`、`engine.handleMemoryLevel(level)`

---

## 3. HarmonyOS 调度与 `OH_QoS_SetThreadQoS` 策略

`44df8da` 实测证明 HarmonyOS `LEM-AL00` 在连续热态推理（9.5–10.5 ms）快于 Android 天玑 9200+（13.5–14.1 ms），但在每 500 ms 一句的实时字幕流中因占空比仅 ~2%，OpenHarmony 调度器会在约 3.5 秒后将普通后台线程压至小核最低频（首跳飙至 150–190 ms）。

正式 [bindings/harmony](../bindings/harmony) N-API 封装按线程角色显式设置 QoS（基于 API 12+ `libqos.so` `OH_QoS_SetThreadQoS`，运行时不可用时静默回退）：

- **推理工作池（`inference` worker threads）**：默认 **`QOS_DEFAULT`**（不干预内核默认 EAS 调度；仍支持宿主通过 `OpenOptions.qosLevel` 按机型显式覆写）。
- **控制/预热/关闭线程（`control` / `closer`）**：默认 `QOS_UTILITY`，避免后台预加载和卸载争抢 UI 渲染与前台推理资源。

> **真机实测结论（`LEM-AL00` / OpenHarmony 7.0.0.111，12 核麒麟 SoC，亮屏前台签名调试 HAP 跑官方 ArkTS + N-API + `ModelStore` SDK，`mappedImmutable` + 500 ms 间隔 × 30 句）**：
> - 功能全绿：`modelStoreOk = true`，`zh-Hans -> ja-Jpan-JP` 输出精确匹配 `また明日ね。翌日、いい?`，`warmPreload = 1.39 ms`，`queuedCancel = 1.16 ms`，`handleMemoryLevel(CRITICAL)` 释放 `26.42 MiB` 后 `resident = 0`、`deferred = 0`。
> - 500 ms 字幕流亮屏对照：
>   - **`QOS_DEFAULT`（默认）**：P50 **`52.39 ms`** / P95 **`63.94 ms`** / Mean **`57.82 ms`** / Max `167.22 ms`
>   - **`QOS_USER_INTERACTIVE`**：P50 `87.87 ms` / P95 `175.87 ms` / Mean `99.30 ms` / Max `184.13 ms`
> - **根因**：`hidumper --cpufreq` 显示该机小核 `cpu0–3` 常驻 `1430 MHz`，而中核 `cpu4–9` 空闲时低至 `418 MHz`（慢 3.4 倍）。给计算型推理线程常驻设置 `QOS_USER_INTERACTIVE` 会促使 EAS 将线程迁移到 `418 MHz` 谷底的中核簇，导致爬频前出现 140–184 ms 毛刺；保持 `QOS_DEFAULT` 反而稳定在 `P95 63.94 ms`。宿主用于实时字幕时仍须配合前台活跃窗口保活（如 `setWindowKeepScreenOn(true)`），避免熄屏后触发 `SUSPEND_MANAGER` 冻结进程。

---

## 4. 三端正式构建与真机验收入口

| 平台 | 构建命令 | 产物 | 真机验收入口 |
|---|---|---|---|
| **Apple (iOS + macOS)** | `sh bindings/apple/build.sh` | `target/apple/Translations/CTranslations.xcframework`、`target/apple/Translations.zip` | `bindings/apple/Examples/iOS/TranslationDemo.swift`（内置 6 项真机 `TranslationEngine` 验收面板，一键输出 JSON 报告） |
| **Android (ARM64 16 KiB)** | `python3 bindings/android/build.py --host-test` | `target/android/translations.aar`、`target/android/sample-unsigned.apk` | `bindings/android/sample/MainActivity.kt`（支持单模型与 `TranslationEngine` 真机验收及 `onTrimMemory` 接入） |
| **HarmonyOS (ARM64)** | `python3 bindings/harmony/build.py` | `target/harmony/libs/arm64-v8a/libtranslations_ffi.so`、`libtranslations_ohos.so` 与完整 HAR 目录 `target/harmony/translations-har/` | `bindings/harmony/src/main/ets/TranslationEngine.ets` + `bindings/harmony/build.py --verify-device <HDC_KEY>`（自动打包本地调试签名 HAP 真机跑完整 ArkTS + N-API 验收与 QoS 对照实测） |
