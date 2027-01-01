# 离线翻译引擎设计

**状态　[第一阶段实现与验证记录](benchmarks/pivot.md)已建立。第二阶段的[管理库](../crates/translations-engine/src/lib.rs)已在 Mac 完成 [L1](../crates/translations-engine/tests/l1.rs) 和 [L2～L5](../tools/engine/verify.py) 验证，移动端准入仍待评审。** 原设计基于 `47fafbc`。原生对照固定为 Mozilla Translations [`69c16b73`](https://github.com/mozilla/translations/tree/69c16b73f5e907466799d79e14b8df2241479c41)。[总体设计](design.md)记录现有单模型契约，[兼容性矩阵](compatibility/matrix.csv)只覆盖已测试的直译。

**当前范围。** 第一阶段的真机和资源验收独立进行。第二阶段按双模型常驻方案先在 Mac 开发 `translations-engine`，串行冷加载，复用权重和独立会话。生产预算、设备准入、后端默认值和低内存排空仍须实测及确认。旧单模型 API 和 C ABI 保持原行为，新引擎默认 `Auto + Prefer`、`Guarded + Natural`，每跳独立选型，最多经英语中转一次。

[范围与依据](#1-范围与依据) · [路由规则](#2-路由规则) · [跨端接口](#3-跨端接口) · [中转推理](#4-中转推理) · [内存与并发](#5-内存与并发) · [实施与验收](#6-实施与验收)

## 1. 范围与依据

### 两个交付阶段

1. **验证推理与存储。** 在 `translations` 内完成[中转原语](#4-中转推理)、有界重切、自然排版和逐条交付。通过测试桥接采集[阶段验收证据](#交付顺序)，不提前建设目录、调度器和正式 SDK。
2. **按证据交付管理层。** 第一阶段通过后，再接入[热更新目录](#目录热更新)、选型、缓存和三端 SDK。若所有目标配置均通过双驻留验收，第二阶段省去分阶段加载调度器。

### 职责分层

| 层次 | 负责的工作 | 边界 |
|---|---|---|
| `translations` | 复用 [Model](../crates/translations/src/model/mod.rs#L67) 和 [Translator](../crates/translations/src/runtime/mod.rs#L45)，提供单跳推理、第一跳带标注输出、第二跳按标注输入 | 只接收模型或会话、文本、生成选项、排版参数和取消令牌。不了解产品目录、设备和档位 |
| `translations-engine`（第二阶段新增） | `TranslationEngine` 统一解析清单、语言、路线及排版配置，管理加载、缓存、预算和取消 | 同一 Cargo 工作区内仅依赖 `translations`。推理库不反向依赖管理层，单模型调用方无需链接它 |
| C ABI 与三端 SDK | [已有 C ABI](../crates/translations-ffi/include/translations.h)、[Kotlin/JNI](../bindings/android/Translations.kt) 和 [Swift](../bindings/apple/Sources/Translations/Translator.swift) 保留。鸿蒙当前仅有[测试桥接](../tools/compat/bridge.c)，须补正式 ArkTS/N-API 封装 | `translations-ffi` 复用原库并接入管理库。三者的普通与构建依赖均保持零第三方依赖 |
| 平台宿主 | 下载并验证清单和模型，原子安装，提供设备策略与系统内存通知，调度后台任务 | 平台不重复实现路由或推理规则。[项目下载工具](../tools/compat/registry.py)用于开发验证 |

`translations` 提供 `pivot(first, second, inputs, options, cancel)`，并将分步执行限定为 `to_pivot`、`from_pivot` 与自有中间结果。中间结果不借用第一模型，接口不暴露词表、张量或工作区。第一阶段由测试调用方传入语言与边界规则，第二阶段由管理库按清单提供同样的参数。

本期只处理纯文本和显式批量请求。暂不做语言识别、任意多跳、简繁字形转换、HTML 恢复、对齐输出、在线质量估计或译文缓存。

### 模型覆盖和档位决策

以 [Mozilla 注册表](https://storage.googleapis.com/moz-fx-translations-data--303e-prod-translations-data/db/models.json) 的 `2026-12-31T00:45:33Z` 快照及[版本锁](../tools/compat/models.lock.json)为准。共 61 个语言代码，112 个 `Release`、5 个 `Release Android`、5 个 `Release Desktop`、4 个 `Nightly` 和 25 个未标注版本。以下数量假设对应集合的模型全部可用，未扣除产品限制。

| 统计集合 | 版本数 | 直译方向 | 英语中转方向 | 中转版本组合 | 两跳架构无交集的方向 |
|---|---:|---:|---:|---:|---:|
| 全部 | 151 | 118 | 3,422 | 5,594 | 1,158 |
| 三种 Release 标记合并 | 122 | 113 | 3,136 | 3,656 | 1,409 |
| Release + Release Android | 117 | 113 | 3,136 | 3,363 | 1,409 |
| Release + Release Desktop | 117 | 113 | 3,136 | 3,363 | 1,578 |

复算方法如下。分别从快照和版本锁提取每个有向语言对的版本集合 `V(s,t)` 及架构集合 `A(s,t)`。按选择的发布集合过滤，方向按语言代码去重，版本按方向和完整版本号去重。

1. 枚举非英语的有序对 `(s,t)`，排除同语言、已有直译边、缺少 `s → en` 或 `en → t` 的组合。全量为 `60 × 58 − 58 = 3,422`。`hbs` 和 `nn` 在这份快照中只能作源语言。
2. 对保留的方向分别累加两条边的版本数乘积，得到版本组合数。按两条边架构集合的交集为空计数，得到最后一列。该列不等于两个模型架构不同的版本组合数。
3. 移动端集合有 `1,409 / 3,136 = 44.93%` 的中转方向连一种共同架构都找不到。剩余 1,727 个方向也只保证至少一种交集。强制两跳同架构会失去大量可用路径。因此普通调用按偏好逐跳选择，要求固定档位的调用方显式选 `Strict`。

移动端和桌面端统计集合各有 **109/113 个方向只有一个版本**，仅 `en-az`、`en-ta`、`hu-en`、`ru-en` 各有两个。移动端 117 版含 45 个 `tiny`、72 个 `base-memory`、0 个 `base`。按初始映射，`Balanced + Strict` 缺 41 个方向。SDK 按方向显示实际可选档位，不承诺每个方向都有三档。

项目在 `8326713`、2 倍上限下使用 FLORES-200 的 1,012 条中译英样本评测，`tiny / base-memory / base` 的 BLEU 分别为 25.48、27.05、28.54，Android 平均耗时为 7.44、18.50、20.79 ms，鸿蒙为 7.16、17.98、19.88 ms。`tiny` 在这个方向未标注发布渠道。这些数据只用于确定候选顺序，其他方向、两跳质量和眼镜功耗需要各自测量。

## 2. 路由规则

### 目录热更新

- **只转换一次。** 开发期工具把 [Mozilla 版本锁](../tools/compat/models.lock.json)、产品批准范围、结构模板和有序候选表转换成版本化二进制清单。宿主可内置首启清单，也可下载兼容更新。三端直接传清单字节，不各自解析上游 JSON 或构建嵌套 C 数组。新增兼容版本可独立发布，未支持的架构、算子或协议仍需升级 SDK。
- **分离目录与本地状态。** 目录只给出模型身份、文件角色、相对资源标识、大小、摘要和策略。宿主验证清单来源与完整性，限量解压到新目录，逐文件校验后原子安装。安装实例、受控本地路径和设备限额通过独立的简单描述传入。远端清单不能指定本机任意路径、放宽本机限制或覆盖仍在使用的文件。
- **解析后一次发布。** `open` 和 `updateInventory` 每次只接收一份完整清单 `TrBytes`。由 `translations-engine` 统一解析和验证。格式固定为小端文件头加带类型和字节长度的记录。头部含魔数、格式版本、最低引擎能力、总长度和记录数。对总量、记录数、单条长度及字符串长度设上限，先检查边界和整数溢出再分配。拒绝截断、尾随垃圾、非法 UTF-8、重复键、悬空引用和未知必选字段。可选未知字段按长度跳过。
- **失败保留旧快照。** 目录及已验证安装状态通过一致性检查后再整体切换。旧快照和已准入请求的文件读取权不受失败影响。`revision` 用于诊断和更新顺序，计划按[实际依赖](#计划有效性)复核。注册和选路不读取权重。本地安装描述最多 16,384 条，仍校验重复键与已验证安装的路径。新目录不再引用的本地内容不参与新快照，也不删除其文件。

### 模型身份和准入

| 标识 | 用途 |
|---|---|
| `ModelKey` | 规范源语言、目标语言、完整版本和 `ContentKey`。用于批准、版本锁定、路由、错误和各跳结果。151 条只有 147 个不同版本字符串，禁止用版本号或目录名代替身份 |
| `ContentKey` | 发布工具生成的 32 字节不透明 ID。输入为按固定角色顺序编码的布局、文件角色、大小及摘要，不含语言别名、目录路径或安装代次。只有内容、布局及加载后端兼容时才共享物理实例 |

清单、`NeedsInstall` 和修复清单直接携带 `ContentKey`。Kotlin、Swift、ArkTS 原样传递和比较 32 个字节，不自行拼接字段或计算该 ID。宿主仍须按清单逐文件验摘要。同一 ID 对应冲突描述时拒绝更新，保留旧快照。

磁盘实例按 `ContentKey` 记录 `Missing / Verified / Corrupt`。有效的 `Verified` 实例自动满足指向该内容且获批的逻辑键。安装 `no-en` 后，获批的 `nb-en` 可直接复用，权限和返回方向独立。撤销某一绑定不删除共享文件。损坏按物理实例隔离，最后一个逻辑引用、在途读取和映射退出后才能回收。

Android 与鸿蒙共用移动端产品清单，基础为通用 `Release`，再逐个纳入已通过双端验证且获产品批准的 `Release Android` 版本。当前仅通用渠道会缺少 `zh-en`、`ja-en`、`ko-en`、`en-ko`、`en-ru`。Mac 默认候选范围为 `Release` 与 `Release Desktop`，眼镜使用独立清单。上游发布标记、网络架构和产品档位分别保存。跨渠道、Nightly 或未标注版本必须明确批准，新版本不继承旧版本授权。

### 语言和路径

`resolve` 只读快照，输出 `Ready(RoutePlan)`、`NeedsInstall(missingPackages, repairPackages)` 或结构化错误。只执行 `Ready` 计划，不触发下载。按下列顺序决定路线。

1. **规范化。** 校验标签、忽略 ASCII 大小写并统一 `_` 和 `-`。优先完整标签和受控别名，再按语言的默认脚本表处理地区，如 `en-Latn-US → en`、`ru-Cyrl-RU → ru`、`ja-Jpan-JP → ja`、`ko-Kore-KR → ko`。地区回退涵盖 `es-MX`、`pt-BR`、`fr-FR`、`de-DE`、`en-AU`、`ar-SA`、`nb-NO` 等明确登记的组合。不得剥掉未知脚本、变体或扩展来强行命中。未知语言或未批准的脚本映射报 `UnsupportedLanguage`，矛盾参数报 `InvalidArgument`。
2. **保留中文脚本。** `zh`、`zh-Hans`、`zh-CN`、`zh-SG`、`zh-Hans-CN` 映射到 `zh`。`zh-Hant`、`zh-TW`、`zh-HK`、`zh-MO`、`zh-Hant-TW` 映射到 `zh_hant`。显式脚本优先于地区，如 `zh-Hant-CN` 仍选繁体。
3. **同语言与特殊方向。** 规范化后相同则校验输入、取消和关闭状态，返回 `Identity`，原样保留文本，不申请模型或排队等待加载。简繁互转报 `ScriptConversionUnsupported`。已核对 `en-nb / en-no`、`nb-en / no-en` 两组文件逐角色相同。保留 `no`、`nb`、`nn` 三个语言标识，禁止 `no ↔ nb` 自动绕英语翻译，缺少专用直译时报 `UnsupportedDirection`。内容相同不能据此推断语义等价。
4. **直译优先。** 完整目录有该方向时固定 `Direct`。未安装、损坏、档位缺失、未获批和预算错误均在该方向内处理。`hr / sr / bs` 不自动改写为 `hbs`。将 `hbs-en` 作为候选后备方案需先验证各语种、拉丁及西里尔脚本的质量，并单独批准映射。
5. **英语中转。** 无直译方向且 `allowPivot=true` 时，仅在两端都不是英语的情况下尝试 `s → en → t`。缺少任一条边则报 `UnsupportedDirection`，给出失败跳号和方向。禁止递归或隐式第三跳。

上述统计表保留原始结构口径。扣除简繁和 `no ↔ nb` 四个方向后，全量目录最多 3,536 个不同语言方向，移动端统计集合最多 3,245 个。实际可用范围还受批准、安装、引擎能力和资源约束。

### 档位和回退

每个版本在一个产品策略内只属于一档。初始映射为 `Fast → tiny`、`Balanced → base-memory`、`Quality → base`。变更映射须有该方向的质量和设备实测依据并发布新策略。`Auto` 负责选择实际档位。

产品清单为每个 `(方向, 请求档位)` 提供有序 `ModelKey` 列表。发布工具按下表生成初始顺序，同档版本必须显式排序。清单更新时拒绝重复项、无序冲突和方向不匹配。运行时按列表扫描，不按版本名或注册顺序猜测优先级。

| 请求 | 每跳的候选顺序 |
|---|---|
| `Auto + Prefer`，默认 | 先用产品对该方向的实测排序，未配置时眼镜用 Fast 顺序，手机用 Balanced 顺序，Mac 用 Quality 顺序 |
| `Fast + Prefer` | Fast → Balanced → Quality |
| `Balanced + Prefer` | Balanced → Fast → Quality |
| `Quality + Prefer` | Quality → Balanced → Fast |
| 显式档位 + `Strict` | 两跳各自只能使用指定产品档位。`Auto + Strict` 无确定目标，返回 `InvalidArgument` |

1. **硬约束。** 先核对版本锁、批准范围和 `Strict`。版本不存在报 `VersionUnavailable`，方向或档位冲突报 `InvalidArgument`。严格档位缺失报 `TierUnavailable`，存在却未获批报 `ModelNotAllowed`。显式锁定或严格选定的版本不能自动更换。
2. **逐跳扫描。** `Prefer` 取第一个已批准、健康、已安装且预算可行的候选。唯一候选也要通过约束。多版本按清单顺序选择，清单内的重复键在注册时拒绝。仅缺文件时返回 `NeedsInstall`，优先保留已安装的一跳，按内容键去重缺包清单，安装后重新解析。
3. **只在必要时核对备选组合。** 两跳首选都能单独运行仍须检查组合峰值。首选不能双驻留时，按第一跳、第二跳的列表顺序查找可双驻留的获批组合，找到即停止。若均不可行且设备允许低内存模式，按同一顺序选择能分阶段执行的组合。当前移动端 3,136 个理论中转方向中，2,917 个只有一种组合，215 个有两种，4 个有四种。无需组合评分，临时繁忙不触发换档。
4. **报告调整。** 每跳返回实际模型、架构、渠道和原因，如 `TierAbsent`、`NotApproved`、`NotInstalled`、`CorruptModel`、`BudgetUnknown` 或 `Budget`。排除损坏版本时附修复清单。锁定或严格选定的版本损坏、某跳全部候选损坏时报 `IntegrityError`。执行期间发现损坏立即停止并隔离，不自动重跑。临时 I/O、取消和生成超限不标记为损坏。

**固定决策样例**　以下假设移动端统计集合的 117 个版本均获测试批准，使用初始档位映射，全部已安装、健康且预算充足，除非行内另有条件。

| 请求 | 必须得到的结果 |
|---|---|
| `zh-Hans → da`，Balanced + Prefer | `zh-en` 选 `base-memory`，`en-da` 只有 `tiny`，第二跳返回 Fast 和 `TierAbsent` |
| 同方向，Balanced + Strict | `TierUnavailable`，第 2 跳，零次加载 |
| `zh → ja`，Auto，缺英日包 | `NeedsInstall` 只列 `en-ja`，不先生成英文 |
| `hu → en`，Balanced，仅安装同方向的 Fast | Prefer 返回 `Direct` 和 `NotInstalled` 调整原因。Strict 返回所缺的 Balanced 包 |
| `hu → en`，Balanced 包已知损坏，Fast 正常 | Auto 或 Balanced + Prefer 选 Fast 并报告 `CorruptModel`。Balanced + Strict 或锁定损坏版本报 `IntegrityError` |
| `hu → en`，Balanced 在加载中首次发现损坏 | 当前请求报 `IntegrityError`，不自动重跑。下一次 Prefer 可选健康的 Fast |
| `zh → en`，Auto，唯一获批包的候选表损坏 | `IntegrityError`，第 1 跳，返回修复清单 |
| `zh → ja`，已安装，一跳缺少结构数据且无可用模板 | `BudgetUnknown`，列出缺资料的模型。资料齐全但分阶段仍放不下时返回 `ResourceLimit` |
| `zh → en`，Fast + Strict | `tiny` 未获批，返回 `ModelNotAllowed`。Prefer 可选择已批准的 `base-memory` 并报告原因 |
| `zh → nn` | 缺 `en-nn`，返回 `UnsupportedDirection`，第 2 跳 |
| `zh-CN → zh-Hans`、`zh-CN → zh-TW` | 前者为 `Identity`，后者返回 `ScriptConversionUnsupported` |
| 只装 `no-en`，请求 `nb-NO → en` | 两键均获批且指向同一有效 `ContentKey` 时选 `nb-en`，重复下载和权重分配均为零。若 `nb-en` 未获批则拒绝 |

## 3. 跨端接口

以下是第二阶段目标接口。当前 Mac 实现见 [Rust 配置](../crates/translations-engine/src/lib.rs)、[C 扩展接口](../crates/translations-ffi/include/translations_engine.h)、[Swift 异步入口](../bindings/apple/Sources/Translations/TranslationEngine.swift)和[主机示例](../tools/engine/check.swift)。SDK 在后台执行 Rust 同步调用。可先确认计划，也可传路由参数由 SDK 解析一次。单条详细请求复用一项详细批量请求。

| 操作 | 输入、结果和约束 |
|---|---|
| `open`、`updateInventory` | 接收紧凑清单和独立的本地安装信息，初始化或原子替换快照。预算和设备限制由宿主设置 |
| `listLanguages`、`listModels` | 分开返回源和目标能力、直译或中转、可安装、已安装和已驻留状态。仅列产品允许展示的版本 |
| `resolve` | 输入 `source, target, tier=Auto, policy=Prefer, allowPivot=true, mode=Guarded`，可按跳锁定版本。可选 `format`，省略时 Guarded 用 Natural，Mozilla 用 Faithful |
| `preload` | 尝试预热计划，分阶段时只预热第一跳。逐跳返回已驻留、已跳过或失败，不承诺永久常驻 |
| `translate`、`translateBatch` | `Guarded` 成功只交付完整结果。任一输入不完整即报错，不交付部分数组 |
| `translateDetailed`、`translateBatchDetailed` | 单条或逐条交付完整、部分或失败结果。单条复用一个槽位的详细批量实现。字幕推荐此入口 |
| `unload`、`trimMemory`、`invalidate` | 空闲后释放、按字节回收、强制失效三种独立语义。均不删除磁盘文件 |
| `memoryStats`、`close` | 查询实际占用及估算，或停止接收工作并安全关闭 |

### 计划有效性

`RoutePlan` 记录所属引擎、原始及规范语言、路径类型、档位策略、生成及排版模式、各跳 `ModelKey`、安装代次、选型依据及依赖的策略。计划不持有权重。`Identity` 不依赖模型。

- 全局 `revision` 变化时只复核相关依赖。无关语言包更新、缓存冷热和软释放不使计划过期。新装了更优模型时，原版本仍可用且策略未变，已确认的计划继续有效。重新 `resolve` 才选择新版本。
- 准入时原子复核所属引擎、语言及路由规则、涉及的模型身份、批准、安装代次和相关策略。若规范语言、相关策略或路线已变化，模型被替换、撤回或强制失效，或中转方向新增必须优先的直译边，则返回 `StalePlan`。调用方重新解析，禁止自动替换已确认的模型。最新内存限额另行检查，按第 5 节返回预算或繁忙错误。
- 准入成功时取得所有版本的文件读取权，第二跳延后加载也使用原实例。普通更新保留在途任务的读取权，新请求使用新快照。确认损坏等强制失效按第 5 节终止。未获准的排队请求在出队时重新检查。

### 结果与失败范围

**`Guarded` 普通入口只有在全部输入均满足 `complete=true` 时才返回成功。** 下表适用于该模式。允许部分结果的业务使用详细入口。`Strict` 只约束选型。旧单模型接口仍遵循[原契约](design.md#1-使用接口)。

| 情况 | 普通入口 | 详细入口的对应槽位 |
|---|---|---|
| 本来没有源段，如纯空白 | 空串，成功 | `Complete` |
| 全部有效段正常完成 | 完整译文 | `Complete` |
| 中转第一跳超限或重复 | `OutputLimit`，不进入第二跳 | `Failed`，本条不进入第二跳 |
| 原有源段，全部中间段译空 | `EmptyPivot` | `Failed(EmptyPivot)` |
| 仅部分中间段为空 | `IncompletePivot`，原因 `SkippedEmpty` | 跳过空段，翻译其余段，返回 `Partial` 和原缺失段号 |
| 直译或第二跳超限、重复 | `OutputLimit` | 有目标文本则 `Partial`，否则 `Failed` |
| 单条非法 UTF-8、自身超限或无法安全重切 | 返回首个失败索引及原因 | 仅本条 `Failed` |
| 共享模型故障、请求取消、关闭拒绝、整批资源超限 | 整批失败 | 整批失败 |

- **空段。** 仅在 `Guarded` 第一跳正常结束后，按每条输入统计源段数 `N` 和按第二词表编码后有内容 ID 的英文段数 `K`，不计 EOS。`N = 0` 返回空串，`N > 0 且 K = 0` 报 `EmptyPivot`。`0 < K < N` 记 `SkippedEmpty`。普通入口在第二跳推理前返回 `IncompletePivot` 和首个缺失段号，详细入口只翻译其余有效段。`Mozilla` 诊断对照仍按[原生规则](#第二跳长度)传递空段和部分译文。
- **批量。** 先检查调用结构和 4,096 条输入上限。详细入口先按声明长度排除自身超过 1 MiB 的单项，再逐项校验 UTF-8 和段数。单条超过 4,096 段时仅剔除该条。剩余输入的原文或中间英文各自累计超过 1 MiB，或任一跳累计超过 4,096 段，整批报 `ResourceLimit`。重切后复核，不截尾。空批返回空数组。普通入口先检查单项长度和 UTF-8，再获取模型，分词阶段发现不可交付的输入时不启动本跳推理。Mozilla 诊断及引擎允许的超限文本仍按原生规则传递。
- **逐条交付。** 结果与输入一一对应。移除异常项或空段后按原索引重新组批，记录成员。`Partial` 必须有可交付的目标文本且 `complete=false`，否则为 `Failed`。单条失败不暴露英文中间结果，不自动重试。
- **结果与错误。** `TranslationResult` 返回 `text, complete, route, mode, format, legs[], repairPackages[]`。每跳附模型键、调整原因、停止原因和重切记录。错误带 `code, stage, hop, direction, modelKey, inputIndex, segmentIndex, stopReason` 和缺包或修复信息。阶段为 `Resolve / Acquire / Load / Tokenize / Decode / Compose`。跳号从 1 起，索引从 0 起。批量错误按原输入、原段顺序定位，默认日志不含原文、译文和本地路径。

### ABI 和异步语义

| Rust 同步入口 | C ABI 对应入口 | 完成条件 |
|---|---|---|
| `TranslationEngine::open(config, inventory)` | `tr_engine_create` | 返回引擎句柄，不加载模型 |
| `engine.update_inventory(catalog, installed)` | `tr_engine_update_inventory` | 一份清单字节和本地安装描述，成功才发布 |
| `engine.resolve(&options)` | `tr_engine_resolve` | 只返回计划、待安装清单或错误中的一种。SDK 的便捷翻译调用在内部完成本步 |
| `engine.translate(&plan, text, &cancel)` | `tr_engine_translate` | 单条结果或带阶段的错误 |
| `engine.translate_batch(&plan, texts, &cancel)` | `tr_engine_translate_batch` | 结果长度等于输入数，空批返回空数组 |
| `engine.translate_detailed`、`engine.translate_batch_detailed` | 共用 `tr_engine_translate_batch_detailed` | 单条传入一项，每个槽位有独立状态与错误 |
| `engine.close()`、释放最后一个所有者 | `tr_engine_close`、`tr_engine_free` | 先关闭入口，所有在途引用退出后才销毁 |

- Rust 复用 `Model::translator_with_mode`。路由计划和[单跳组批计划](../crates/translations/src/runtime/plan.rs#L13)分开。优先通过 C 暴露引擎入口，底层两跳原语先在 Rust 内独立测试。
- C ABI 只传长度明确的字节、固定宽度状态值、简单描述和不透明句柄。清单字节与输入仅在同步调用中借用，长期使用的数据由 Rust 持有。普通文本沿用现有结果读取方式。批量逐项状态和文本偏移用一份只读视图，复杂诊断可选一个带版本的缓冲区。避免为每个内部字段增加 getter。视图随所属句柄释放，旧符号和 0～11 错误码含义不变，panic 不得跨 ABI。
- SDK 使用专用、有界的后台执行器承载同步引擎调用、文件 I/O 和排队等待。Kotlin 使用专用 dispatcher，Swift 使用独立工作队列，ArkTS 使用后台工作线程并在 JS 线程交付结果。禁止长时间占用 UI、应用共享的 `Dispatchers.Default` 或 Swift 协作线程池。提交、等待和执行共用请求的超时与取消状态，避免两层无界队列。
- Kotlin 协程、Swift `Task` 和 ArkTS `CancellationToken` 均绑定每请求独立的 [TrCancel](../crates/translations-ffi/src/lib.rs#L185)。登记唤醒后复查取消。工作线程和取消回调都退出后再释放句柄。取消、关闭拒绝和提交结果只能有一个最终状态，已提交后宿主丢弃结果也须释放句柄。

### 三端调用示例

以下均假设宿主已初始化 `engine`，使用相同产品快照与已安装模型。示例请求中文译丹麦语，调用方可从 `legs` 判断第二跳的实际档位。

**Android · Kotlin**

```kotlin
val result = engine.translate(
    text = "明天见。", source = "zh-Hans", target = "da",
    tier = Tier.Balanced, policy = MatchPolicy.Prefer
)
```

**HarmonyOS · ArkTS**

```typescript
const result = await engine.translate({
  text: '明天见。', source: 'zh-Hans', target: 'da',
  tier: Tier.Balanced, policy: MatchPolicy.Prefer
})
```

**macOS · Swift**

```swift
let result = try await engine.translate(
    text: "明天见。", source: "zh-Hans", target: "da",
    tier: .balanced, policy: .prefer
)
```

## 4. 中转推理

### 固定上游行为

基线为 macOS ARM64 原生、[固定推理参数](../tools/native-options.yaml)、关闭译文缓存、纯文本、忠实拼接。以下链接固定到同一个上游提交。

| 入口 | 必须复现或明确区分的行为 |
|---|---|
| [BlockingService::pivotMultiple](https://github.com/mozilla/translations/blob/69c16b73f5e907466799d79e14b8df2241479c41/inference/src/translator/service.cpp#L83-L130) | 通过 `translateMultipleRaw` 执行完整第一跳，按输入索引取出目标 `AnnotatedText`。为第二模型逐项建请求并重新组批，全部完成后按原索引组合 |
| [AsyncService::pivot](https://github.com/mozilla/translations/blob/69c16b73f5e907466799d79e14b8df2241479c41/inference/src/translator/service.cpp#L164-L200) | 第一跳回调保留原响应并将带标注的目标交给第二跳，第二跳入线程安全队列，完成后调用 `combine`。它允许不同请求共享调度。本项目三端异步只包装同步引擎，同一次显式批量内组批 |
| [ResponseBuilder](https://github.com/mozilla/translations/blob/69c16b73f5e907466799d79e14b8df2241479c41/inference/src/translator/response_builder.cpp#L25-L69) 和 [AnnotatedText](https://github.com/mozilla/translations/blob/69c16b73f5e907466799d79e14b8df2241479c41/inference/src/translator/annotation.cpp#L13-L35) | 逐段解码，通过 `FAITHFUL` 保留段前间隙和最后的尾部空白，记录目标文本中的边界。原生非 WASM 行为作为基线 |
| [makePivotRequest](https://github.com/mozilla/translations/blob/69c16b73f5e907466799d79e14b8df2241479c41/inference/src/translator/translation_model.cpp#L138-L151) 和 [processFromAnnotation](https://github.com/mozilla/translations/blob/69c16b73f5e907466799d79e14b8df2241479c41/inference/src/translator/text_processor.cpp#L255-L287) | 按第一跳目标句段的 UTF-8 字节范围，用第二模型源词表逐段编码，手工补其源 EOS。没有再次分句，也没有调用普通 [wrap](https://github.com/mozilla/translations/blob/69c16b73f5e907466799d79e14b8df2241479c41/inference/src/translator/text_processor.cpp#L219-L253) |
| [combine](https://github.com/mozilla/translations/blob/69c16b73f5e907466799d79e14b8df2241479c41/inference/src/translator/service.cpp#L15-L31) | 保留第一跳源和第二跳目标。上游还取第二跳质量分，有第一跳对齐时会重映射。本期只交付纯文本和两跳执行信息，不生成对齐或质量分 |

**核对依据**　用 `zh-en--cjk_retrain_base-memory_cNY_yaJCStGwnTeXgW8A5w` 的原生 2 倍记录前 1,012 组，筛出单段、正常 EOS、非空且不含换行的 861 条英文。用 `en-ja--llmaat_finetune10M_qe8_f2_ApiGGQIwTKuF9i_k3n9Q2Q` 的普通 `driver --tokenize-only` 入口重分，25 条变成多段，例如第 2 条的 `Dr.`。剩下 836 条中，去掉 EOS 后两个词表的 ID 序列相同数为 0。这只是分词检查，不能据此声称中转译文已经通过。

### 共同执行路径

1. 第一跳沿用[直接分词](../crates/translations/src/tokenizer/split.rs#L162)，每段最多 127 个内容 ID 加源 EOS。按原序[拼接](../crates/translations/src/tokenizer/split.rs#L209)时保存忠实英文、各段 UTF-8 半开范围、原输入和段索引、原文切点与边界类型。强制切段要检查切点两侧的原文字节，将相邻空白范围与已有间隙取并集，覆盖被后词 `▁` 吸收的空白。此标记仅供最终排版使用，不改写原生间隙或中间英文。
2. 第二跳按已有英文范围调用第二模型的[源词表编码](../crates/translations/src/tokenizer/codec.rs#L177)，将词范围映射回整份英文。每个实际送入模型的段都补第二模型的源 EOS，位置在最后一个词的末端。禁止传递第一跳目标 ID 或再次运行普通分句器。没有任何第一跳源段的输入沿用现有空译文语义。
3. 每跳分别按含 EOS 长度升序组批，满足 `批内最大宽度 W × 段数 ≤ 1,024`。按各自模型的共享词表属性、整批源 ID 和词典重建候选集合、补齐和投影，独立计算长度上限。依据为[按模型调度](https://github.com/mozilla/translations/blob/69c16b73f5e907466799d79e14b8df2241479c41/inference/src/translator/aggregate_batching_pool.cpp#L11-L29)、[长度桶](https://github.com/mozilla/translations/blob/69c16b73f5e907466799d79e14b8df2241479c41/inference/src/translator/batching_pool.cpp#L29-L75)和[候选表生成](https://github.com/mozilla/translations/blob/69c16b73f5e907466799d79e14b8df2241479c41/inference/marian-fork/src/data/shortlist.cpp#L269-L320)。
4. [原生等长段比较](https://github.com/mozilla/translations/blob/69c16b73f5e907466799d79e14b8df2241479c41/inference/src/translator/request.cpp#L110-L116)在同一请求内按段号，不同请求按指针。Rust 固定按 `(长度, 输入索引, 段索引)` 排序。独立调用即使同模型也不自动合批。跨批边界会改变候选集合，必须能按跳记录批内成员、宽度、掩码和候选 ID，不能把跨批换位当成无影响的同批换位。
5. 同步对照以 `BlockingService::pivotMultiple` 为准。异步上游用于理解标注交接和索引，SDK 自身的取消及完成次数由三端调用测试验证。每跳结束及进入下一阶段前检查取消。中间英文只由本次请求持有，用完即释放。

### 第二跳长度

**首版保留 128 的常规快路径，第二跳按需扩到 160，均含源 EOS。** 1,024 仅是单批补齐后的 token 预算。首跳仍按 127 个内容 token 加 EOS 切段。两个模型各自用实际批宽 `W` 决定注意力宽度和生成长度。

| 规则 | `Mozilla` 原生对照 | `Guarded` 应用默认 |
|---|---|---|
| 长度与循环 | [固定 2 倍](../tools/native-options.yaml)，不检测重复，保留原生实际输出 | [3 倍并检测循环](design.md#3-模型与计算)，从 `2 × W` 开始检测，EOS 优先 |
| 第一跳未正常结束 | 按上游标注继续，记录两跳停止原因，`complete=false` | 不把残缺英文传给第二跳，按[交付规则](#结果与失败范围)处理 |
| 已有英文段为空或规范化后无词 | 仍补一个 EOS，空范围位于该段末端 | 不做仅有 EOS 的推理，保留间隙和原段号。按[有效段数](#结果与失败范围)返回空串、部分结果或错误 |
| 第二跳宽度 129～160 | 不拆段，最多 320 个解码位置 | 不拆段，最多 480 个解码位置 |
| 超过 160 | `ResourceLimit`，记录实际宽度和段号，单列为首版范围外 | 按英文文本边界重切及重新编码，标记 `Rewrapped`。无合法切法报 `ResourceLimit` |

### 安全重切

仅对 `Guarded` 中超过 160 的英文父段重切，不调用普通分句器。词间空格可能属于下一个词的 `▁` 前缀。[独立解码](../crates/translations/src/tokenizer/codec.rs#L236)会去掉该前缀，直接拼接可能将 `in the` 变成 `inthe`。

1. **一次定位。** 复用判长时的完整编码，按原英文字节范围一次标记安全边界。以当前游标后第 159 个内容 ID 的末端偏移（半开区间的 `end`）为候选上界。剩余不超过 159 个时先试段尾。零长、重叠范围和规范化展开按完整原字符组处理。
2. **先查上界，再回退。** 若上界 `pos` 是安全的 UTF-8 边界且未到段尾，先检查 `text[pos..]` 的首字符。若为空白，优先将此处的连续分隔空白按原字节完整取为 `gap`，允许其末端超过 `pos`。左段止于空白起点，下一段从 `gap.end` 开始。不能只扫描 `text[..pos]`。上界未命中时，依次选窗口内最靠后的标点后空白、普通词间空白、无空白的分隔标点、安全字符边界。域名、网址和数字内部的连接标点不参与标点优选，也不据此补空格。切点的选择优先级与排版类型分别处理。标点只归一侧，不得切开组合序列、Emoji、回退字节或用户符号。
3. **独立编码。** 只对候选子串调用 `vocab.encode`。超过 159 个内容 ID 则严格缩短窗口重试。成功后补源 EOS，复用该编码，将原文和 token 游标推进到下个未消费范围。禁止反复编码剩余全文。首版初始防护值为每个子段最多试编 8 次，父段累计试编字节数最多为原长度的 8 倍，含成功尝试，不含首次完整编码。每次检查进度、取消和预算，耗尽报 `ResourceLimit`，不得截尾。
4. **回填。** 保留原输入、父段、子段、英文和间隙范围及切点类型，标记 `Rewrapped`。子串和间隙按序必须逐字节还原英文，允许重编码改变 ID。每个子段重新组批、应用本跳上限并按[切点类型拼接](#最终文本排版)。

**切点回归。** `en-da` 正式版输入 `"in ".repeat(159) + "the city"`。第 159、160 个内容 ID 的范围分别为 `[473,476)`、`[476,480)`。断言 `pos=476` 时先取 `gap=[476,477)`，下一段从 477 的 `the` 开始，不回退一个词。仅将该空格换成两个普通空格或一个 U+00A0 时，`gap=[476,478)`，游标到 478。三例独立重编码后两段含 EOS 的宽度均应为 160 和 3，原始间隙只保存一次。

### 宽度与位置编码

**实现门槛。** 同步检查[注意力缓冲区](../crates/translations/src/inference/mod.rs#L65)、[单查询宽度断言](../crates/translations/src/inference/query.rs#L99)、K/V、掩码、投影、[位置表扩展](../crates/translations/src/inference/mod.rs#L286)和[舍入生成器](../tools/native/positions.cpp)。保留第一跳 128 的上限，单独定义第二跳 160 的容量。访问编码器前至少准备 `W` 行，解码步超出现有行数时按实际 `limit × dimension` 扩容并检查溢出。不得把扩容目标写死为 384 行。验证 256、384、512 三种维度前 480 行，原 384 行逐位不变。覆盖第 385 步、最后一步和扩容后会话复用。

参考[上游长度桶](https://github.com/mozilla/translations/blob/69c16b73f5e907466799d79e14b8df2241479c41/inference/src/translator/batching_pool.cpp#L56-L75)及[长度判定](https://github.com/mozilla/translations/blob/69c16b73f5e907466799d79e14b8df2241479c41/inference/marian-fork/src/translator/beam_search.cpp#L490-L506)。未验证宽度不得放行。位置表和注意力缓冲按实际需要扩容，重切后仍须检查[整批限制](#结果与失败范围)。

Mac M5 用[注意力检查脚本](../tools/native/attention.py#L90)的合成函数扩展检查宽度 129～160 和头宽 32、48、64。与 Accelerate 对照的 22,320 个值逐位一致。编码器每个形状抽查 20 个值，解码器检查完整输出。此结果只支持归约顺序的可行性，扩宽后的 Rust 内核和端到端输出仍须单独验证。

### 长度取样依据

六条路线选取 `Release + Release Android` 集合的对应版本。全量统计枚举所有 `源 → en` 和 `en → 目标` 的异语言版本对，包含仅供底层验证的组合。使用锁定语料与 SentencePiece 0.2.1，按第一跳原段解码，检查拼回的文本与已有输出逐字节一致，再用第二跳源词表分别编码并加 EOS。以下是**第二跳输入长度测量**，没有执行第二跳神经网络。

| 范围 | 口径 | 观察结果 |
|---|---|---|
| 六条重点路线 | Mac 重新执行默认第一跳，7,200 组中 1 组触发保护，7,199 组进入重新编码 | 9,210 个片段，P95 为 45，最大 87。普通翻译入口会将其中 226 个片段重新切分 |
| 全部 5,594 种版本组合 | 复用已证实与 Guarded 正常结果相同的原生记录，第一跳原超限的 18 组另跑 Guarded，补入其中正常结束的 10 组 | 8,661,824 个片段与版本组合，9 个超过 128，最大 135。9 个样本集中在 `ja-en` 第 276 组和 `ug-en` 第 162 组 |

复核超过 128 的回归样本时使用 1 起算的语料行号。`ja-en` 的移动端 `base-memory` 第 276 组接 `en-az / en-mr / en-sr` 各为 130。`ug-en` 第 162 组接 `en-be / en-gu / en-kn / en-ml / en-mr / en-te` 分别为 131、129、132、134、135、131。`en-az` 使用 `base-memory`。这 9 项均已用现有 Rust 普通分词输出去掉分段 EOS 后交叉核对内容 ID。

不同版本组合会重复使用同一段，不能将该比例当作用户发生概率。160 为首版工程边界。真实口语、ASR 残句及异常字节回退必须另测。

### 最终文本排版

`TextFormat` 独立于生成策略。旧 API 使用 `Faithful`，原生对照使用 `Mozilla + Faithful`，新引擎默认 `Guarded + Natural`。仅处理最后一跳相邻非空输出的边界。保留推理标注，不计算额外展示偏移，不做全文正则清洗。

- `Faithful` 原样还原间隙，包括重切保存的 `gap`。`Natural` 参考[上游间隙处理](https://github.com/mozilla/translations/blob/69c16b73f5e907466799d79e14b8df2241479c41/inference/src/translator/annotation.cpp#L44-L135)，以目标语言策略和切点证据决定。首尾空白、段落、换行、缩进、制表符和结构性空白优先保留，跳过的空段不额外产生分隔符。被跳过的英文父段自身字节不属于间隙。保留每个原始间隙，Natural 在相邻非空译文之间统一处理跨空段的普通空白，不能丢失结构性空白。
- 初始策略覆盖当前 59 个目标语言代码。`zh / zh_hant / ja` 省略普通句间空白，其余 56 个按空格分句。泰语等特殊语言单独验证，未通过或没有配置时回退 `Faithful`。第一阶段由测试参数提供策略。
- 强制切段只看切点证据和相邻字符。译文边缘已有空白、原切点两侧均为 ASCII 字母数字、两侧均为数字或紧邻 `- / @ . : _` 时不补空格。其他情况要求译文左端为字母、数字或闭合标点，右端为字母、数字或起始标点。字母数字用 `char::is_alphanumeric`，闭合和起始标点分别取成对括号及引号的右、左符号。判不定时保留原间隙。此规则不推断词义。

| 自然排版的边界 | 处理顺序 |
|---|---|
| 自然句 | 空格分句目标缺间隔时补一个普通空格。中文及日文移除普通句间空格串。NBSP 仅在已标明是普通句间分隔时规范化 |
| 第一跳强制切段 | 先还原实际间隙或被 `▁` 吸收的原空白，只还原一次。无空白时，仅对 `zh / zh_hant / ja` 到空格分句目标应用上面的补空格条件 |
| 第二跳重切 | 优先原样还原 `gap`。无间隙字符切点保持相连。标点切点仅在空格分句目标、左侧以分隔标点结尾且右侧为字母数字时补空格。原切点的连接符和连续数字优先保持 |

用固定片段验收。英文自然句 `It rained today.` 与 `Please bring an umbrella.` 间补空格。强制切点两侧为 `Economy` 和 `announced`、原切点是相邻汉字时补空格。`inter` 和 `national` 来自连续 ASCII 串或无间隙字符重切时保持相连。中文自然句间的两个普通空格应移除，换行和制表符保留。

## 5. 内存与并发

### 存储与映射

1. **先优化 `Owned`。** 保留现有内存输入。目录入口从[一次性读入整套文件](../crates/translations/src/model/mod.rs#L211)改为按角色读取和解析。先保留需要长期持有的权重视图，每份词表解析后及时释放原始字节。对[候选表](../crates/translations/src/model/shortlist.rs#L25)验证流式读取或分块解析，避免整份文件和展开后的数组长期重叠。保留大小、边界、角色和完整性检查。分别测加载峰值、首译和稳定占用。
2. **再验证 `Mapped`。** 只对安装后不可变、允许本地随机读取的 [INT8 权重](../crates/translations/src/model/weights.rs#L9)做只读映射原型。两种后端共享经校验的权重视图。映射持有文件和安装实例的有效引用，最后一个视图退出后解除映射。逐平台验收后才决定是否默认启用。
3. **维持零第三方依赖。** 在最小平台适配模块中按目标 SDK 核对 `mmap / munmap` 的声明、`off_t` 宽度、标记、页对齐、长度和失败返回值。系统调用失败后立即用 [`std::io::Error::last_os_error()`](https://doc.rust-lang.org/std/io/struct.Error.html#method.last_os_error)取得错误。各目标编译和 ABI 检查独立执行，未验证的平台用 `Owned`。
4. **区分建立失败和访问故障。** 映射建立失败时，先释放本次资源，再核算是否能回退到 `Owned`。文件摘要或布局异常走损坏路径。映射建立后的截断、失去访问权或 I/O 故障可能引发 [`SIGBUS`](https://developer.apple.com/library/archive/documentation/FileManagement/Conceptual/FileSystemProgrammingGuide/PerformanceTips/PerformanceTips.html)，不能依靠 `Result` 或 `catch_unwind` 恢复。不能保证整个映射期间文件可访问时不启用映射。文件暂不可读时延后加载并报 I/O 错误，不强行重试。
5. **保护用户文件。** 覆盖锁屏、后台切换、系统内存压力、更新和删除防护。Apple 移动端单独核查[数据保护类别](https://support.apple.com/guide/security/data-protection-classes-secb010e978a/web)和首次解锁条件，不为映射降低保护等级。破坏性故障模拟只允许隔离的测试进程和专用测试文件，不触碰在用模型。

### 动态预算

由 Rust 管理模块根据已验证的文件角色和大小、维度、层数、词表规模、存储后端、实际批宽和生成模式估算。版本锁本身不提供运行时内存上界。按支持的结构提供通用公式，允许宿主注入带版本和适用条件的设备校准值。无需逐模型、逐 ABI 编译一张固定预算表。

| 项目 | 估算与复核时机 |
|---|---|
| 模型 `R` | 解析时按内容键和后端估算权重、词表、索引、候选表。加载后按实际容量修正。映射占用按机型策略保留工作集余量，不按零成本准入 |
| 加载峰值 `L` | 含本模型的 `R` 和同时存活的解析缓冲、读取副本及可能的跨接口复制。切换后端须重新申请 |
| 会话 `S` | 按实际段长、批宽、网络形状和候选数申请位置表、K/V、投影、logits 和临时区。空闲会话按保留容量计费 |
| 请求 `I` | 计入排队输入、分词、标注、中间文本、生成 ID、输出与未释放的结果缓冲。各阶段都限制字节数 |

`resolve` 依据元数据预判资源可行性和执行方式，不读取权重，不触发淘汰。未加载时使用结构估算和最小工作区检查，不能对所有短句都按最长段和整个目标词表预留。没有可行组合且仍有候选缺少估算依据时返回 `BudgetUnknown`。有依据却连最小执行额度都不够时返回 `ResourceLimit`。仅受当前占用影响时允许有界等待或返回 `Busy`。先只读计算清退闲置资源后的峰值，准入成功才更新 LRU、命中统计和软释放标记。普通入口的长度和编码错误在提交准入前返回。`Ready` 不保证任意长度请求均可执行。

**内存核算边界**　`memoryLimitBytes` 约束引擎管理的分配与预留。共享存储只计一次，新增的实际分配从预留额转入相应分类。`idleCacheBytes` 是总额内的空闲缓存目标。映射工作集余量单独计入准入成本。分配器滞留、OS 页缓存和宿主额外副本还需由平台留出空间。进程实际峰值另测，不承诺消除系统级 OOM。

```text
managed = ownedModels + loading + sessions + requestBuffers + reservedUnused
admissionCost = managed + mappedWorkingSetAllowance
admissionCost <= memoryLimitBytes
```

首版每个引擎只有一个实际冷加载名额，直译、中转、预热和重试共用。热模型推理可在预算内并发。下表用于比较 A、B 两跳的冷态方案，假设串行加载并在交接时归还上一跳工作区。已有占用、保留的闲置会话和其他任务另计。各项为本次请求的估算值，不能替代实际分配前的复核。

| 执行方式 | 冷态所需额度 | 取舍 |
|---|---|---|
| 单模型直译 | `I + max(LA, RA + SA)` | 只申请一跳的加载和推理资源 |
| 双模型常驻 | `I + max(LA, RA + LB, RA + RB + SA + SB)` | Mac 同时持有两套会话及工作区，权重只按实例计一次 |
| 分阶段加载 | `I + max(LA, RA + SA, LB, RB + SB)` | 假定可释放 A 的工作区和权重，只保留中间标注后加载 B。省内存，但连续请求可能反复读盘 |

若 A、B 的加载峰值各为 100 MiB，驻留各为 40 MiB，会话各为 5 MiB，扣除 `I` 后串行双常驻需要 140 MiB，并行加载可能达到 200 MiB。后续若开放并行加载必须重算同时存活的峰值并重新验收，不能沿用此表。

移动端中译日的两套 `base-memory` 文件分别为 52.03 和 47.30 MiB。连续字幕优先预热并复用两套模型。若每条都释放再加载，单次可能重复处理 99.33 MiB 文件，物理读盘量还受系统页缓存影响。须记录重载次数和延迟，不能靠反复驱逐维持表面预算。

### 准入与调度

- **常规模式。** 先复用已验证的驻留实例，按设备配置允许的后端加载，必要时清退闲置工作区和 LRU 权重。双驻留任务一次取得两跳加载承诺和当前所需额度，同一物理实例的预留只扣一次。加载者先取得预算再占用唯一冷加载名额，禁止持有该名额等待预算。可用有界并发处理驻留模型。
- **低内存模式。** 仅对[实测需要兜底的配置](#交付顺序)实现单任务排空。分阶段请求到达有界队首后，停止新的模型任务和预热准入，允许已有任务及它们依赖的加载完成。空出资源并复核计划后，预留两阶段峰值的较大者及中间数据。执行 A，交还会话并释放其权重，确认实际归还所需额度后再加载 B。正常返回、取消、超时、失败都必须解除排空状态。关闭时不重新开放准入。
- **排空期间。** `Identity`、状态查询、取消和关闭不占模型槽，可越过排空等待。排队期间不持有部分模型或加载名额。模型任务采用有界的先到先服务队列，队满或等待超时报 `Busy`。预热优先级最低且可取消。不得因为一时繁忙改换模型。
- **运行时扩容。** 分词、第二跳重编码、候选投影和扩容前按实际需要复核。仅允许非阻塞追加额度，失败即退出，禁止占着第一模型等第二模型的预算。大块分配先检查溢出，使用 `try_reserve` 等可失败接口，扩容覆盖新旧缓冲同时存活的峰值。已确认计划不隐式换版本。

### 按键共享和释放

磁盘状态和内存状态独立。内存条目按 `Unloaded → Loading → Ready → Evicting → Unloaded` 转移，加载失败进入 `Failed`。每个加载任务绑定物理内容、安装实例和独立的 `loadGeneration`。仅同一有效存储实例共用一次加载。不能仅凭文件路径、版本名或全局 `revision` 发布结果。

| 事件 | 规则 |
|---|---|
| 加载和发布 | 短临界区登记预留、代次和等待者。发布前核对安装实例、加载代次、实际授权、关闭状态和剩余需求。迟到事件只能结算本次资源，不能复活已失效实例或覆盖新条目 |
| 取消与失败 | 单个取消只解除当前等待，归还私有额度。最后一个等待者离开且无预热需求时撤销当前加载代次。在分块读取、哈希校验和解析阶段间检查取消，尽快释放冷加载名额。实际占用和共享预留保留到加载者退出。失败通知同代次的有效等待者，重试使用新代次 |
| 会话 | 权重不可变共享，每个在途任务独占 `Translator`。工作区按存储实例与模式复用。清除上一次请求的状态，取消、异常和超大工作区不回池 |
| `unload` | 软释放。无实例返回 `NotResident`，空闲时回收并返回 `Released`，加载中或有人在用时返回 `Deferred` 并标记空闲后释放。新的合法请求可撤销该标记、复用相同有效实例，加载中的任务按剩余使用需求决定是否回填，禁止重复加载 |
| `trimMemory` | 先缩减闲置会话，再按最近最少使用顺序回收闲置模型。`trimMemory(0)` 停止预热，本次目标仅影响当前对象，运行中的对象归还时执行待释放动作，后续新请求继续使用原缓存配置。返回已释放与待释放字节，不取消有效翻译 |
| `invalidate` | 硬失效。立即阻止新借用和迟到回填，撤销相关计划，唤醒等待者。确认物理内容损坏时在安全检查点终止依赖该实例的任务，返回 `IntegrityError`。强制撤销授权时返回 `ModelNotAllowed`。不释放仍被使用的对象 |
| 普通清单更新 | 新请求采用新快照，旧请求按准入时固定的读取权完成，旧版本不再向新任务发布。无关变动不得使其他路线失效。旧实例的故障不能污染修复后的实例 |
| `close` | 原子进入 `Closing`，拒绝新工作，唤醒未准入请求并返回 `Closed`，停止预热。已准入任务可完成或单独取消。最后一个任务和加载者退出后释放缓存。关闭不等待在途请求。回收安装前在后台调用 `close_and_wait` 等待所有模型读取者和锁外释放完成，所有调用与回调退出后才 `tr_engine_free`，已交付结果独立释放 |

**锁与通知。** 取消令牌的回调登记锁与引擎状态锁禁止嵌套。取消方设置标记，在令牌锁内取得安全的通知引用，解锁后唤醒。工作方在引擎锁外登记、复查和注销通知，按条件循环检查取消、超时和状态。I/O、解析、推理、宿主回调及实际资源销毁均在引擎锁外执行。所有退出路径对每份预留和引用只结算一次。

## 6. 实施与验收

以下是分阶段验收条件。[第一阶段记录](benchmarks/pivot.md)区分已验证的底层能力与待评审的产品目标。管理库、C ABI 和 macOS 主机入口的验证与第一阶段分开记录。三端正式 SDK 仍待验收。

### 交付顺序

1. **第一阶段只验证推理与存储。** 扩展[原生驱动](../tools/compat/reference.cpp#L57)调用 `BlockingService::pivotMultiple`。先在 Mac 完成独立中转原语、160 宽度、有界重切、两种排版和详细结果，再优化 `Owned`、验证 `Mapped` 原型。使用测试桥接，不依赖管理库和正式 SDK。
2. **进入第二阶段的条件。** 先取得两组证据，缺测项列为阻塞。第一组为六条重点路线的目标语 BLEU、chrF、完整率与人工抽检。第二组为 Mac、Android、鸿蒙上 `Owned / Mapped` 的内存、缺页和持续字幕延迟。按机型和模型对评估双驻留可行性，列出后端、内存峰值、P95 及对应预算。
   - 任一合格后端在持续负载和内存压力下均达标，该配置直接采用双驻留。若所有目标配置均达标，不开发低内存排空调度器。
   - 只有双驻留不达标且分阶段可行的配置才实施[单任务排空](#准入与调度)。两种方式均不可行时，按选型和预算规则返回错误。
3. **第二阶段才建设管理层。** 在工作区增加 `translations-engine`，接入目录、预算、缓存、C ABI 和正式三端 SDK。同机复核原型与正式接口的差异，旧 API 保持兼容。

### 测试入口与分级

第一阶段用已加载会话和测试桥接验证底层。第二阶段保留[旧单模型驱动](../tools/compat/device.rs)作对照，新增通过公开引擎和 SDK 的验收，覆盖选路、加载、完整与详细结果。诊断来自同次推理，原型数据不能代替正式 SDK 结果。

| 级别 | 执行时机 | 必测内容 |
|---|---|---|
| L1 | 每次相关修改 | 全部 `61 × 61` 对、别名、批准范围、损坏及缺包、锁定、预算、计划有效性、状态机。打乱目录顺序结果相同，解析期间不读权重 |
| L2 | 日常开发 | 选 20～30 个代表性版本组合，覆盖 3 种架构、5 层解码器、16K/32K/64K、独立与共享词表、关闭字节回退、CJK、拉丁文字和 RTL，配合下文专项边界集 |
| L3 | 阶段验收及三端真机 | `zh → ja`、`ja → zh`、`zh → da`、`es → de`、`ar → ja`、`ko → zh` 各 1,200 组，每端每模式 7,200 组。另用最终目标语言人工参考译文评估质量 |
| L4 | 首次全量验收 | 仅 Mac，全部 5,594 种结构组合各 2 组（短句、多句各 1 组），共 11,188 组。简繁 5 对和 `no ↔ nb` 两对共 14 组只验证底层并检查产品拒绝，其余 5,587 对共 11,174 组走新引擎 |
| L5 | 首次接入引擎及核心推理行为变化时 | Mac 直译 151 个版本、181,200 组，使用 Faithful 分别核对两种生成模式。Mozilla 对照原生，Guarded 检查原 181,156 组正常结果及 44 组历史超限。真机复测受影响路径 |

L2 固定版本、样本行号和覆盖理由。L3 的一致性清单专供测试构建，三端锁定相同版本、审批配置、输入、排版、模式和预算。仅靠默认候选渠道交集，六条路线中只有 `es → de` 与 `ar → ja` 能取到共同版本。生产策略独立测试，禁止为测试扩大发布范围。

L4 按源语言预选确实形成单段和多段的样本，记录输入、哈希和覆盖结果。例行全组合检查以两组为基数。重要发布或推理内核大改时启用扩展集，每对至少 10 组，共至少 55,940 组。L2 的 9 个真实超长样本及专项边界用例必须另跑，不能用普通样本代替。每种模式分别统计，不得把结构覆盖率当作质量结论。

### 正确性与边界

- **原生对照。** 未插桩 `pivotMultiple` 输出作为原始译文字节基准。独立诊断程序先与未插桩结果核对，再记录第一跳英文、段范围和间隙、第二跳源 ID 和 EOS、各跳批次成员及顺序、掩码、候选集、目标 ID、停止原因。禁止以两次普通翻译代替原生中转。异步验收针对本项目 SDK 的取消和回调。
- **按行为判定。** `Mozilla + Faithful` 在支持范围和相同批次下要求输出、候选及 ID 零差异。仅同批等长段换位时复核成员、行宽、段序和输出。跨批变化保留原始差异，按两跳实际成员回放定位，不能把回放成功计入首轮通过。`Guarded` 核对 3 倍参考前缀和独立停止规则。空段跳过、超长重切和 Natural 排版分别与固定期望对照。非预期差异必须为零。
- **宽度与重切。** 固定复测[9 个真实超长样本](#长度取样依据)，另构造 127、128、129、135、159、160、161、256 及超过 1,024 的输入。覆盖[切点回归](#安全重切)中的三种间隙、词中切点、试编超限、连续零长范围、组合字符、Emoji、用户符号、无安全切点及第 385～480 步。断言原文还原、段号正确、各段含 EOS 不超过 160。用长度翻倍的无空白长串核对第 159 个 ID 锚点、游标进度和试编总量上界，预算耗尽必须明确失败。超出原生安全范围的样本只在 Rust 验证。
- **批量与恢复。** 用 31、32、33、97 条各宽 32 的等长句验证组批。20 条字幕的第 17 条分别注入首跳或末跳循环、全空、三段中一段译空。逐一检查普通单条、普通批量、详细单条、详细批量。普通成功必完整，详细入口保留其他 19 条。另测无源段、单条非法 UTF-8、单项与累计超限的边界。
- **更新与排版。** 验证无关更新、授权撤销、同版本重装、别名及新直译边。固定自然句、标点切点、强制切段、无间隙字符重切、双空格、NBSP、缩进、换行、连字符和网址样本，核对[规则示例](#最终文本排版)。切换排版不改变原始 token 和推理范围。
- **清单与 ABI。** 校验三端 `ContentKey` 的精确字节和长度。覆盖含零字节、截断、整数溢出、非法 UTF-8、重复键、冲突描述、未知字段、无效引用和更新失败回滚。`no-en` 可供获批的 `nb-en` 复用，`nn` 不合并。验证独立撤权、跨端错误、缓冲所有权和旧接口兼容。
- **结果隔离。** 按平台和入口保存矩阵。缓存键包括实际参与构建的 crate、桥接与驱动摘要、清单、策略、模式、排版、重切规则、模型键、输入批次和原生版本。第二阶段扩展[源码指纹](../tools/compat/build_runner.py#L25)，管理库变化必须使对应结果失效。保留差异行号和复现命令。

### 并发与真机资源

1. 16 个请求首次同时借用同一实例，实际加载一次。对不同实例验证冷加载并发峰值为 1。控制时序覆盖仅取消首个等待者、全部取消、加载取消后立即切换目标、启动中关闭、软释放后马上复用、硬失效和旧任务迟到。验证无重复回填、死锁、重复交付和资源泄漏。
2. 注入预算未知、刚好满足和独占仍不足，覆盖分配失败、反向资源竞争、延迟释放结果和重复关闭。启用低内存路径的设备另测排空期间的新任务阻止、在途退出、`Identity` 通行、取消或超时恢复，以及任一跳失败后预算归还。未启用的配置须验证无法双驻留时明确报错。
3. 同机同语料依次比较原有目录加载、优化后 `Owned` 和 `Mapped`，有低内存兜底时再比两种调度。测试映射失败回退、模型更新、删除防护、锁屏和后台切换、低内存告警及缺页恢复。记录冷启动、各跳和总耗时、P50/P95、重复读取量、缓存命中、峰值及回落。每 500 ms 一条字幕持续施压，记录积压、丢弃、温控和功耗。
4. Apple 分别记录 `phys_footprint`、脏页、压缩和干净映射页。Android 记录 [PSS、RSS、Private Dirty 和文件干净页](https://developer.android.com/topic/performance/memory/guide/concepts)。鸿蒙记录系统可取得的进程、私有和映射页指标，缺失项标为未采集。映射长度、实际驻留和引擎记账分栏报告。不得由单一指标推断实际节省量或跨平台直接比较。

### 端到端质量

- 六条重点路线用 [FLORES-200 语言映射](../tools/compat/corpus_languages.json) 对应的 1,012 条 `devtest` 原文和**最终目标语言**的同行人工参考，记录版本、评分工具、分词及排版设置。报告 BLEU、chrF、完整率、截断、重复、空段、重切和失败数。评分保留全部输入的分母，失败行按空输出计入全样本分数，另列成功子集。排版和模型变化分开对照。
- 用批准的口语和 ASR 样本补测半句、专名、日期、金额、否定句和易混语言。按路线抽查误译和漏译，定位第一跳或第二跳。不得以第一跳分数或两跳耗时之和代替端到端评测。
- 首次为每个方向与设备建立基线，评审后固定质量、完整率、P95、峰值内存和功耗阈值。未测项目标为待验证，缺少对应产品验收证据时不宣称达标或默认启用实验性策略。
