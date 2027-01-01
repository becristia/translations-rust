# 宿主模型存储与不可变目录管理规范（`ModelStore`）

`TranslationEngine` 在开启 `mappedImmutable` 时直接对磁盘权重文件建立只读 `mmap`。为了在热更新、损坏修复与并发推理期间彻底杜绝 `SIGBUS`、半截写入和磁盘泄漏，Apple / Android / HarmonyOS 三端 SDK 均提供零外部依赖的 `ModelStore` 参考实现，统一遵循以下磁盘契约。

---

## 1. 磁盘目录布局

所有文件位于应用私有不可备份存储根目录 `<root>` 下（Apple：`Application Support` + `isExcludedFromBackup = true` + `NSFileProtectionCompleteUntilFirstUserAuthentication`；Android：`context.noBackupFilesDir`；HarmonyOS：`context.filesDir`）：

```text
<root>/
├── state.v1                 # 原子替换的纯文本状态索引（write .tmp -> fsync -> rename）
├── .staging/
│   └── <hex>-<nonce>/       # 下载/解压临时目录（绝不直接暴露给引擎）
└── models/
    └── <64位小写hex>/
        ├── g1/              # 代次 1（不可变，提交后严禁覆写或截断）
        └── g2/              # 代次 2（修复或升级后原子切换的新目录）
```

### `state.v1` 格式（三端统一）

```text
v1 <nextGeneration>
<64-hex-content> <generation> <health>
```

- `health`：`1` = `VERIFIED`，`2` = `CORRUPT`。
- 实际目录路径由 `<root>/models/<hex>/g<generation>` 唯一确定，避免跨路径迁移产生相对路径漂移。

---

## 2. 生命周期与防 `SIGBUS` 状态机

1. **冷启动清理（最安全 GC 时机）**：
   - 在调用 `TranslationEngine.open(...)` **之前**打开 `ModelStore(root, pruneStaleOnOpen = true)`。
   - 此时进程内尚未建立任何权重映射，自动清扫上次崩溃残留的 `.staging/*` 与未被 `state.v1` 引用的旧代次 `g<old>` 目录。
2. **安装与修复（`EngineError.missing` / `EngineError.repair`）**：
   - 遇到 `code == 26 (NeedsInstall)` 或 `code == 19 (Integrity)` 时：
     - 若是损坏修复，先调用 `store.markCorrupt(error.repair)` 持久化损坏标记；
     - 调用 `staging = store.stagingDirectory(for: content)` 获取隔离临时目录并写入下载文件；
     - 调用 `store.commit(content, fromStaging: staging, ...)`：校验非符号链接、校验可选 SHA-256、设置平台文件保护属性、分配递增 `generation`、原子重命名至 `models/<hex>/g<gen>` 并原子刷盘 `state.v1`；
     - 调用 `engine.updateInventory(catalog, installed: store.installations())` 热切换至新代次，旧代次对在途读取者仍保持有效。
3. **运行期空间回收**：
   - **严禁**直接删除仍在 `state.v1` 中或可能仍有 `mmap` 读取者的旧目录。
   - 仅当 `engine.unload(content)` 返回 `RELEASED`（无活跃引用），或 `engine.closeAndWait()` 正常返回后，方可调用 `store.reclaimUnused()` 回收被替换或已移除的旧代次目录。

---

## 3. 三端入口

| 平台 | 实现文件 | 预提交校验 |
|---|---|---|
| **Apple (iOS / macOS)** | [ModelStore.swift](../bindings/apple/Sources/Translations/ModelStore.swift) | 内置 `CryptoKit` 流式 SHA-256 + 符号链接拒绝 + `completeUntilFirstUserAuthentication` + `isExcludedFromBackup` |
| **Android (API 24+)** | [ModelStore.kt](../bindings/android/ModelStore.kt) | 内置 `MessageDigest("SHA-256")` 流式校验 + `canonicalFile` 符号链接拒绝 + `FileDescriptor.sync()` |
| **HarmonyOS (ArkTS)** | [ModelStore.ets](../bindings/harmony/src/main/ets/ModelStore.ets) | 内置 `@ohos.file.fs` `lstatSync` 符号链接拒绝 + `fsyncSync` + 可选自定义文件校验回调（引擎加载时强制全量 SHA-256） |
