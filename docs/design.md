# translations-rust 设计与执行计划

目标是让应用直接加载 Mozilla 发布的模型，在 macOS、iOS、Android 和 HarmonyOS 上离线翻译。项目自研 Rust 推理流程，复用通过对照测试的底层 Rust 算子。优先解决 ARM64 单句延迟和内存占用，再优化批量吞吐。自研代码采用 Apache-2.0。

下文给出[分阶段计划](#6-分阶段计划)、单模型 Rust API 和性能预算。直译的实际测试范围见[兼容性矩阵](compatibility/matrix.csv)，复测入口见[全量测试工具](../tools/compat/run.py)。[离线翻译引擎设计](translation-engine.md)已确定中转、模型管理和三端接口的实施方案。独立中转和读取后端的使用与验证见[第一阶段记录](benchmarks/pivot.md)，第二阶段的[管理库](../crates/translations-engine/src/lib.rs)和 [Mac 主机入口](../tools/engine/check-host.sh)已在 Mac 完成验证。正式移动端 SDK 尚待验收。发布时只声明已经通过验证的组合。

[使用接口](#1-使用接口) · [工程边界](#2-工程边界) · [模型与计算](#3-模型与计算) · [正确性验证](#4-正确性验证) · [性能优化](#5-性能优化) · [执行计划](#6-分阶段计划) · [平台与发布](#7-平台与发布) · [基线复现](#8-基线复现)

## 1. 使用接口

### 1.1 加载一次，反复翻译

普通调用只需一个模型目录和输入文本。以下示例使用暂定 crate 名 `translations`。

```rust
use translations::{Error, Translator};

fn main() -> Result<(), Error> {
    let mut translator = Translator::from_dir("references/models/es-en")?;
    let text = translator.translate("Hola, mundo.")?;
    assert_eq!(text, "Hi, world.");

    let text = translator.translate("Esta es una prueba de traducción.")?;
    assert_eq!(text, "This is a translation test.");
    Ok(())
}
```

`Translator` 就是一个可复用的推理会话。默认执行同步、单工作线程、贪心解码。调用方无需准备 YAML、转换权重、选择 CPU 指令集、管理计算缓冲区或启动异步运行时。加载和翻译均不联网，移动应用在后台线程调用。

| 入口 | 约定 |
|---|---|
| `Translator::from_dir(path)` | 自动识别唯一一套已解压模型，内部调用 `Model::from_dir(path)?.translator()` |
| `translator.translate(&str)` | 返回 `Result<String, Error>`。完整译文直接返回，任一段因循环或长度上限提前停止时返回 `Error::OutputLimit` |
| `translator.translate_detailed(&str)` | 返回 `Result<Translation, Error>`。保留已生成的文本，按段报告 `Eos`、`Repetition` 或 `LengthLimit` |
| `translator.translate_batch(&[&str])` | 返回 `Result<Vec<String>, Error>`。保持输入顺序和数量，空数组返回空数组，失败指出输入索引。批处理规则见第 3 节 |
| `Model::from_bytes(ModelBytes)` | 接管权重、候选表和词表字节。词表用 `Shared` 或 `Separate { source, target }` 显式区分，支持应用私有存储和内存加载 |
| `model.info()` | 返回只读的模型结构、词表大小和权重类型。缺少语言方向或发布版本时标为未知，避免从维度猜测 |
| `model.translator()` | 创建持有共享模型的独立会话，默认采用 `GenerationMode::Guarded`。与直接加载目录走同一执行路径 |
| `model.translator_with_mode(GenerationMode::Mozilla)` | 按项目固定的 Mozilla 原生配置创建 2 倍上限对照会话，关闭循环保护 |

`translate` 与 `translate_detailed` 共享内部结果，简易接口把停止原因映射成成功或错误。C 接口和移动端封装使用默认策略，未正常结束时沿用 `TR_OUTPUT_LIMIT`（8）。诊断张量、候选集和逐步分数只在开发工具中提供。

### 1.2 多会话与出错后的行为

```rust
use translations::Model;

let model = Model::from_dir("references/models/es-en")?;
let mut first = model.translator()?;
let mut second = model.translator()?;
```

- `Model` 通过 `Arc` 共享不可变的权重、分词器只读数据、候选表和预处理结果。分别验证所选依赖能否安全跨线程共享。可变的分词缓存留在会话内。
- `Translator` 通过 `&mut self` 串行使用自身工作区。并发请求各用一个会话，应用控制并发数。默认不创建全局线程池，不跨用户请求自动合批。
- 每批开始初始化状态。正常返回、失败、超长或取消后，丢弃本批有效长度、K/V、SSRU 状态、候选表映射和输出引用，只复用缓冲容量。异常大请求之后允许回收多余容量。
- 空文本、纯空白或归一化后没有可翻译片段时返回空字符串。有可翻译片段时按源文本间隙还原首尾空白、换行和段间分隔符。
- 区分文件缺失、目录歧义、数据损坏、架构不支持、资源超限、输出上限和取消。错误携带文件角色、字段或输入索引，默认日志不含原文、译文或权重内容。外部数据错误通过 `Result` 返回。

## 2. 工程边界

### 2.1 自研范围与复用条件

| 范围 | 决策 | 验证与回退方案 |
|---|---|---|
| 模型与执行流程 | 自研 Marian 容器、权重绑定、候选表、分句与组批、Encoder、SSRU Decoder、贪心搜索、内存与会话管理 | 对照固定版本的 Mozilla 原生推理，Rust 发布包脱离上游源码和 C++ 构建环境运行 |
| 矩阵计算 | 保留易审查的 Rust 标量实现，优先评估 [rten-gemm](https://github.com/robertknight/rten/tree/main/crates/rten-gemm) 的 FP32 和 INT8 内核 | 比较整数结果、线程数、预打包副本、GEMV、小矩阵和真机性能。未过验证的路径回退到标量，仅对实测热点编写专用内核 |
| 分词 | 优先评估 [sentencepiece-rs](https://github.com/Rayato159/sentencepiece-rs) 的模型读取、归一化和 Unigram 编解码 | 与上游 SentencePiece 比较 ID 和字节范围。若缺少原文偏移映射，先补足该能力再验收长文本，不能用归一化后的字节下标切原文 |
| 其他算子 | 用切片实现标量版 LayerNorm、Softmax、ReLU、Sigmoid、残差与量化，按需评估 Rust SIMD 库 | 只暴露内部函数，保留逐算子对照测试。第三方张量类型和后端选项不进入公共 API |
| 参考实现 | [LinguaSpark](https://github.com/LinguaSpark/linguaspark)、[MTranServer-Rust](https://github.com/ApliNi/MTranServer-Rust)、[slimt](https://github.com/jerinphilip/slimt) 可用来交叉检查实现思路 | 以固定的 Mozilla 原生结果裁决分歧。核实源码授权后才能复用有版权的实现 |

选定核心依赖前核查实际发布版本、许可证、近期开源维护与问题响应、传递依赖、最低 Rust 版本、ARM64 交叉编译和最终产物体积。记录选择依据及替换成本。特别核对 RTen 的无符号激活语义和分词库对真实词表的支持。候选项目不自动成为正式依赖。

现有单模型入口处理纯文本、直译和 CPU 推理，无需 Python、ONNX 转换、通用计算图、训练框架或 GPU。第一阶段仅在推理库验证[独立中转](translation-engine.md#4-中转推理)和[存储后端](translation-engine.md#存储与映射)。第二阶段在同一 Cargo 工作区增加独立管理库，先做 Mac 开发和验证。生产策略及移动端交付仍须通过[阶段验收](translation-engine.md#交付顺序)。发布工具生成[紧凑清单](translation-engine.md#目录热更新)，宿主负责下载、校验和原子安装，管理库统一解析。HTML 对齐、在线质量估计和服务端部署另行规划。

### 2.2 目录职责

优先建立核心库和 CLI。下表是目标布局，按阶段创建已有实现或测试支撑的目录。

| 路径 | 职责 |
|---|---|
| `Cargo.toml`、`crates/translations/` | Cargo Workspace 和供应用依赖的核心库，`lib.rs` 只导出稳定入口及错误类型 |
| `crates/translations/src/model/` | 容器解析、内嵌配置、权重形状、倍率、候选词典及加载校验 |
| `crates/translations/src/tokenizer/` | SentencePiece 适配、分句、UTF-8 源范围、分段和译文拼接 |
| `crates/translations/src/ops/` | 标量参考、量化、矩阵计算、向量算子和 CPU 特性分派 |
| `crates/translations/src/inference/` | Embedding、注意力、Encoder、SSRU、Decoder、候选输出和搜索 |
| `crates/translations/src/runtime/` | 会话、组批、工作空间、取消和资源上限 |
| `crates/translations-engine/` | 仅依赖 `translations`，负责目录、选型、缓存、预算和调度。推理库不依赖管理库 |
| `crates/translations-cli/` | `inspect`、`tokenize`、`translate`、`benchmark`，复用同一加载与翻译实现 |
| `crates/translations/tests/`、`crates/translations/benches/` | Cargo 可发现的公开 API 集成测试、固定语料清单和算子基准 |
| `tools/`、`patches/`、`references/` | 开发期基线驱动与对照工具、可复现兼容补丁、本地忽略的上游源码和模型。生产构建不读取这些目录 |
| `crates/translations-ffi/`、`bindings/` | 稳定 C ABI，Swift 和 Kotlin 包装及真机示例 |

核心库内部由加载器一次性将权重名称解析为带形状的只读视图，推理循环直接按层访问。算子接收切片、形状和调用方提供的输出空间。初期只为矩阵乘法等确需替换的部分设置内部接口。将 SIMD、文件映射和 FFI 所需的 `unsafe` 局限到小模块，写明长度、对齐、指令集、别名和生命周期约束。

### 2.3 一次翻译的数据流

```text
UTF-8 输入 → 分句 → SentencePiece → 分段、补 EOS、组批
                                        ├─ 源 ID → 候选词与目标投影
                                        └─ 源嵌入 → Encoder → 每层交叉注意力 K/V

零向量或上一步的目标词嵌入 → 位置编码 → SSRU、交叉注意力、FFN
          ↑                                         ↓
          └─ 继续生成 ← 目标 ID ← 贪心选择 ← 候选投影与 Bias
                           ↓
                   停止 → 解码并按原文间隙拼接
```

## 3. 模型与计算

### 3.1 确定支持范围

[Mozilla 模型注册表](https://storage.googleapis.com/moz-fx-translations-data--303e-prod-translations-data/db/models.json) 在 `2026-12-29T00:46:27Z` 的快照包含 151 条模型、118 个有向语言对。其中 `Release`、`Release Desktop`、`Release Android` 合计 122 条、113 个方向。正式记录包含 67 条共享词表的 `base-memory`、45 条共享词表的 `tiny`、5 条独立词表的 `base-memory` 和 5 条共享词表的 `base`。

这些统计用于抽样。按语言方向、发布渠道和完整模型版本选择，禁止默认选数组第一项。同方向同渠道也可能有多个版本。检测到多套文件时由调用者选择明确目录或显式传入字节。兼容性清单以实际加载和翻译通过的版本为单位。

| 首批样本 | 发布渠道 | 架构 | 词表布局 | 核对重点 |
|---|---|---|---|---|
| `es → en` | Release | base-memory | 共享 32,000 | 主基线，逐层对照 |
| `da → en` | Release | tiny | 共享 32,000 | 256 维，2 层解码 |
| `en → zh` | Release | base-memory | 源、目标各 32,000 | 两张同尺寸词表使用不同 ID 空间 |
| `zh → en` | Release Android | base-memory | 共享 64,000 | 大词表、移动端内存 |
| `zh → en` | Release Desktop | base | 共享 64,000 | 512 维，2 层解码，FFN 宽度 2048 |
| `tr → en` | Release | tiny | 共享 32,000 | 旧版元数据，关闭字节回退 |

第 8 节固定首批样本。[全量版本锁](../tools/compat/models.lock.json)覆盖同方向的历史版本和不同渠道。下表包含三组[上游学生模型配置](https://github.com/mozilla/translations/tree/69c16b73f5e907466799d79e14b8df2241479c41/pipeline/train/configs/model)和一个英译立陶宛语的特殊导出。

| 架构 | 编码层 | 解码层 | 隐藏维度 D | 头数 H | 每头维度 | FFN 宽度 |
|---|---:|---:|---:|---:|---:|---:|
| tiny | 6 | 2 | 256 | 8 | 32 | 1536 |
| base-memory | 6 | 4 | 384 | 8 | 48 | 1536 |
| base | 6 | 2 | 512 | 8 | 64 | 2048 |
| en-lt `decoder-emb-depth-5` | 6 | 5 | 512 | 8 | 64 | 1536 |

从 `special:model.yml` 和实际权重共同确定网络。检查 `type`、`dec-cell`、`transformer-decoder-autoreg`、层数、维度、头数、位置编码、激活、残差与归一化顺序、权重共享标记。旧字段缺失只采用有上游依据并经实模验证的默认值。遇到影响计算且不支持的组合时，在加载阶段报错。

### 3.2 文件识别与安全加载

```text
es-en/                              en-zh/
  model.esen.intgemm.alphas.bin       model.enzh.intgemm.alphas.bin
  vocab.esen.spm                      srcvocab.enzh.spm
  lex.50.50.esen.s2t.bin              trgvocab.enzh.spm
                                      lex.50.50.enzh.s2t.bin
```

1. 目录入口只组合文件标识一致的完整套件。共享与独立布局同时存在、缺少词表或候选表、只有压缩文件时给出具体错误。`config.yaml` 服务于原生基线，Rust 核心直接读取模型数据。`.gz` 的下载、解压和校验归模型安装工具。
2. 按[上游容器实现](https://github.com/mozilla/translations/blob/69c16b73f5e907466799d79e14b8df2241479c41/inference/marian-fork/src/common/binary.cpp#L30-L119)读取小端 v1。先读两个 `u64` 表示版本和条目数。每个头包含名称长度、类型、维数、数据长度四个 `u64`。再依次读取全部名称、全部 `i32` 维度、`u64` 填充长度及填充，最后按各头声明的数据长度遍历数据区。
3. 有界读取，检查偏移加法和维度乘法溢出、名称终止符、重复条目、非正维度、截断、类型与有效字节长度。限制外部输入大小、条目数、配置解析深度和工作区申请量。在分配前校验尺寸，不把字节切片直接解释为对齐结构体。
4. 普通 INT8 矩阵按列连续保存，逻辑形状为 `[K, N]` 时，第 `n` 个输出列从 `n × K` 开始。紧跟有效 INT8 元素的四字节 FP32 为权重倍率，随后才是填充。按头记录跳到下一条，不能固定从条目末尾取倍率。
5. `Wemb` 按词行读取。共享嵌入由编码、解码和输出投影共用。独立嵌入绑定 `encoder_Wemb` 与 `decoder_Wemb`，输出与目标嵌入共享。验证 16,000、32,000 或 64,000 项词表与输出 Bias 长度和矩阵形状一致。`Wemb_QuantMultA` 在实模中也是量化标量，按实际条目类型解码。倍率必须有限且大于零。英译中 `cjk_split_vocab_e3B-g-FeQSyTW33DUj2Btw` 的两张词表共用一个 `Wemb`，仍按[原生词表对象](https://github.com/mozilla/translations/blob/69c16b73f5e907466799d79e14b8df2241479c41/inference/src/translator/translation_model.cpp#L38-L49)判断是否把源 ID 加入候选集。
6. 候选表头为六个 `u64`，依次是 magic、checksum、`firstNum`、`bestNum`、偏移数和目标 ID 数。校验 magic `0xF11A48D5013417F5`、文件长度与上游校验值。`u64` 偏移表有源词表大小加一项，首项为零、单调不减、尾项等于目标 ID 数。每个 `u32` 目标 ID 必须在目标词表内。结构校验始终执行。
7. 有可信清单时按版本校验整套文件的字节数和 SHA-256。官方快照只提供权重的解压大小及哈希。另行固定词表和候选表的本地校验值，注明来源。仅靠形状无法识别所有同尺寸错配。

### 3.3 文本、批次与候选集

以[原生文本处理](https://github.com/mozilla/translations/blob/69c16b73f5e907466799d79e14b8df2241479c41/inference/src/translator/text_processor.cpp)和[原生组批](https://github.com/mozilla/translations/blob/69c16b73f5e907466799d79e14b8df2241479c41/inference/src/translator/batching_pool.cpp)为准。Firefox 的 WASM 路径使用另一套分句器，兼容承诺须区分两者。

1. 先按原生 `paragraph` 模式分句，再调用 SentencePiece。读取词表内嵌归一化映射、特殊符号、字节回退和 EOS、UNK 配置。西英样本采用 Unigram、`nmt_nfkc`、256 个字节项和 5 个用户符号，EOS 为 0，UNK 为 1，无 BOS。不要将这些 ID 当成所有模型的常量。
2. 同时保存原文 UTF-8 字节范围和 token ID。空片段跳过，每 127 个内容 token 切段后手工补源 EOS，段长最多 128。若将来允许调整段长，拒绝小于 2 的值。预先限制请求字节数和段数，长文本按段处理，禁止静默丢弃尾部。
3. 在一次请求内，按含 EOS 长度升序组成逻辑批次，满足 `批内最大长度 × 段数 ≤ 1024`，记录顺序、填充和掩码。`translate_batch` 显式允许跨输入组批，结果按原索引还原。分开调用与合批的候选集合及输出上限可能不同，分别建立基线。
4. 按[二进制候选表算法](https://github.com/mozilla/translations/blob/69c16b73f5e907466799d79e14b8df2241479c41/inference/marian-fork/src/data/shortlist.cpp#L269-L320)加入前 `firstNum` 个常用目标词，再取全批源 ID 对应的目标词并集。仅在共享词表时加入源 ID 本身。去重后从 `firstNum` 起顺序补入未选的真实目标词至 8 的倍数，升序建立双向映射。`shortlist: [文件, false]` 仍启用候选表。
5. 按批次准备输出投影和 Bias，只在本批复用。内存受限时可分块计算，但保持同一逻辑批次的候选集和长度上限。用目标词表解码。现有单模型入口和原生对照按原文间隙拼接，保留末尾换行，不全局 `trim`。新引擎的[最终文本排版](translation-engine.md#最终文本排版)独立于生成策略。

### 3.4 数值约定与网络执行

当前配置为 `int8shiftAlphaAll`。[ARM 后端](https://github.com/mozilla/translations/blob/69c16b73f5e907466799d79e14b8df2241479c41/inference/marian-fork/src/tensors/cpu/backend.h#L81-L102)关闭偏移，仍保留预计算激活倍率。[Ruy 路径](https://github.com/mozilla/translations/blob/69c16b73f5e907466799d79e14b8df2241479c41/inference/marian-fork/src/tensors/cpu/ruy_interface.h)采用最近偶数舍入、有符号饱和与 INT32 累加。下式中 `a`、`b` 分别是激活与权重的量化乘数，`Bq` 是模型中已量化的权重。

```text
Aq  = clamp(round_ties_even(A * a), -128, 127)
acc = sum_k(i32(Aq[k]) * i32(Bq[k]))
Y   = f32(acc) * (1.0f32 / (a * b)) + bias
```

使用 `u8 × i8` 算子时，先按上述规则得到有符号值，再以更宽整数加 128 并设置激活零点 128，或做等价的列和修正。核验内核中间饱和、尾块、预打包和偏置处理。用 `-128`、`127`、半整数、全零和最大点积样本逐项验证。保留运算次序，单独核查融合乘加和近似数学函数引入的差异。

| 顺序 | 数据流与实现要求 |
|---|---|
| 1. Embedding | 按行取词向量，计算 `q × (1 / b)`。乘以 `sqrt(D)` 再加位置编码。频率指数的分母为 `D/2 - 1`，前半维为正弦，后半维为余弦，位置从 0 开始 |
| 2. Encoder | 每层依次执行多头自注意力和两层 ReLU FFN。每个子层后执行残差相加和 LayerNorm，`epsilon = 1e-6`。推理关闭 dropout |
| 3. Attention | 线性投影 Q/K/V，拆为 H 头。FP32 计算 `Q × Kᵀ / sqrt(D/H)`，叠加掩码后沿源序列维做稳定 Softmax，再乘 V、合并各头并执行输出投影 |
| 4. 准备解码 | 每个解码层从 Encoder 输出预计算交叉注意力 K/V。每段每层的 SSRU 单元状态清零。首步给零向量加位置编码，后续使用上一个目标词的嵌入 |
| 5. Decoder | 每层按 SSRU、交叉注意力、ReLU FFN 的顺序执行，分别应用残差和归一化。交叉注意力每步只重算查询，复用本批 K/V |
| 6. 输出 | 按[上游输出层](https://github.com/mozilla/translations/blob/69c16b73f5e907466799d79e14b8df2241479c41/inference/marian-fork/src/layers/generic.cpp#L297-L307)基于完整目标嵌入表重算量化倍率，再选择候选行及 Bias。不得按候选子集重算全表倍率 |
| 7. 搜索 | `beam-size = 1`、`skip-cost = true`，使用原始 logits，按原生顺序叠加已有路径分数，屏蔽目标 UNK。将最佳候选映回原词表 ID。遇目标 EOS 立即停止，否则按会话的生成策略停止，保留最后一步和真实停止原因 |

设 `W` 为逻辑批内最长源段的 token 数，含源 EOS。直译及中转第一跳将其限制为 128，[中转第二跳](translation-engine.md#第二跳长度)按需扩展至 160。两种策略都用 `W` 作为注意力补齐宽度，生成上限只影响解码步数。

- 默认模式最多生成 `3 × W` 个目标 token。到达 `2 × W` 且尚未生成 EOS 时开始逐步检查当前段末尾。相同 token 序列连续出现至少 3 次、合计至少 6 个 token 时以 `Repetition` 停止。如此可保留原窗口内正常结束的省略号、强调和其他重复表达。保护只停止后续生成，详细接口保留触发前后已生成的全部 token，不改写译文。位置编码在需要第 257 步时按本批生成上限扩容，直译最多 384 行，中转第二跳最多 480 行。
- Mozilla 对照模式最多生成 `2 × W` 个目标 token。Rust CLI 的 `translate`、`driver` 和 `benchmark` 可加 `--mozilla` 选择该模式。[兼容性矩阵](compatibility/matrix.csv)和原生回归使用此模式。两种模式在最后一步生成 EOS 均记为 `Eos`。

[SSRU 单元](https://github.com/mozilla/translations/blob/69c16b73f5e907466799d79e14b8df2241479c41/inference/marian-fork/src/rnn/cells.h#L1039-L1065)中 `x` 是当前层输入。跨步保存门控后的 `c`，输出使用 `ReLU(c)`。

```text
f = sigmoid(x × Wf + bf)
c = f ⊙ c_prev + (1 - f) ⊙ (x × W)
h = ReLU(c)
```

具体执行顺序见[模型结构](https://github.com/mozilla/translations/blob/69c16b73f5e907466799d79e14b8df2241479c41/inference/marian-fork/src/models/transformer.h)、[位置编码](https://github.com/mozilla/translations/blob/69c16b73f5e907466799d79e14b8df2241479c41/inference/marian-fork/src/graph/node_initializers.cpp#L214-L233)和[搜索实现](https://github.com/mozilla/translations/blob/69c16b73f5e907466799d79e14b8df2241479c41/inference/marian-fork/src/translator/beam_search.cpp)。

## 4. 正确性验证

### 4.1 固定输入和预期结果

沿用第 8 节的原生提交、补丁、模型、配置和单工作线程。原生 CLI 每次把完整标准输入作为一个请求。单句逐条调用、同请求多段、固定多输入批次要分别录制，不能直接拼接单句期望值。

| 覆盖层 | 采集内容 | 通过条件 |
|---|---|---|
| 模型 | 文件清单、类型、维度、偏移、倍率和共享关系 | 与解析清单一致，全部必需权重完成绑定，损坏数据可诊断 |
| 文本与候选 | 分句边界、原文范围、源 ID、EOS、组批顺序、掩码和候选 ID | 序列和顺序完全相同，原文区间合法 |
| 数学算子 | 相同输入和倍率的量化结果、点积累加、反量化与归一化 | INT8 和 INT32 逐项相同，浮点对照满足事先确定的容差 |
| 网络 | 嵌入和位置编码，逐层 Encoder 输出，K/V，逐步 SSRU 状态、前两名分数与目标 ID | 用相同前缀重放，定位首次超差的算子和首次改变选择的解码步 |
| 公开 API | 原始 UTF-8 输入、输出、停止原因，CLI 与库调用 | 固定核心语料译文逐字节相同，目标 ID 与停止位置相同。上限样例另核对简易接口的错误分支 |
| 跨设备与扩大语料 | 各架构、各设备的差异率、首个分歧、译文样例和性能 | 固定回归不可退化。大语料逐条归类差异，有授权参考译文时补充 chrF 或 BLEU，不用平均分掩盖固定用例失败 |

开发用驱动在原生模型已加载的进程内采样。提交小型自编语料、模型清单和必要的期望结果。完整张量、模型权重和第三方受限语料留在本地，按样例和步骤按需导出。性能测试关闭采样。

- 单算子浮点初始判据为 `abs(actual - ref) ≤ atol + rtol × abs(ref)`，从 `atol = 1e-5`、`rtol = 1e-4` 起，用参考结果评估不同张量的误差范围后固定。拒绝意外 NaN、Inf。逐层报告最大绝对误差和超差索引。
- 出现分歧时先核对版本、分词、组批与候选集，再固定原生目标前缀逐层重放，最后检查量化、布局、掩码、路径分数和并列候选。保留第一处差异与前两名分差。原生排序只比较分数，平分时不要假定所有平台都选最小 ID。
- 不能通过修改期望译文、放宽容差或删掉失败样本消除回归。确认模型版本变更时将新旧基线分开保存，记录变化依据。

### 4.2 测试集合

1. 先固化第 8 节的 6 个请求，再扩展到至少 100 个固定西英请求。包括普通句、缩写、数字、日期、标点、URL、邮箱、组合字符、全角文字、Emoji、混合文字、罕见字和用户定义符号。
2. 用实际分词长度构造 126、127、128、129 个内容 token 的边界，覆盖无 EOS 输出到上限、连续换行、单个超长词、空批、部分空输入、混合长度、批预算刚好等于和超过 1024。
3. 截断模型和词表，注入超大维度、非法倍率、未支持的层结构、倒序偏移、越界词 ID、混合版本和缺失文件。对解析器做模糊测试，检查越界、异常分配、崩溃和死循环。
4. 对同一会话执行等长不同文本 A → B → A、先长后短、失败后重试和取消后重试。两个会话并行共享同一模型，结果分别与串行基线一致。切换模型后老会话能安全完成。
5. 每次修改加载或翻译行为，都通过公开 API 或同路径集成测试运行真实模型。记录提交、平台、后端、模型版本、方向、输入、预期和实际输出。P1～P3 记录所验证入口的元数据、ID 或算子输出，P4 起追加最终译文。缺少模型时在真实模型任务中明确失败，不能把跳过计作通过。

## 5. 性能优化

### 5.1 先量出瓶颈

原生 [translator-cli](https://github.com/mozilla/translations/blob/69c16b73f5e907466799d79e14b8df2241479c41/inference/src/app/translator_cli.cpp) 每进程处理一次请求，[后端首次收到批次时加载](https://github.com/mozilla/translations/blob/69c16b73f5e907466799d79e14b8df2241479c41/inference/src/translator/translation_model.cpp#L218-L229)。反复启动 CLI 只能测进程冷启动。热态要用常驻的原生驱动和 Rust 驱动，在各自进程复用同一模型与会话。

- 对照组使用同一机器、模型校验值、语料顺序、批次、输出选项和优化构建。关闭译文缓存，固定一个工作线程，另查数学库和系统框架实际线程数。记录芯片、系统、编译器、CPU 特性、后端及电源状态。
- 冷态至少独立启动 10 次，分别报告模型创建、首次非空翻译和从打开到首译完成的时间。区分进程冷启动与文件系统缓存状态。热态预热 10 次，每组至少测 100 次，重复 3 轮并交替运行两种引擎。
- 按实际源 token 数分短句、中句、接近 128 的长句、长文和固定批次。分别统计分词、候选表、编码、首个目标 token、逐步解码、反分词和完整请求的耗时。端到端统计包含分词与拼接，排除模型下载和控制台输出。
- 给出延迟 P50/P95、目标内容 token/s、句/s、稳态分配次数、常驻与峰值内存、产物体积。目标 token 计数排除 EOS 与填充。先核对译文和生成长度，输出不一致时单列分析，不能据此宣称提速。
- 同设备、同采样口径相对空进程取增量。分别测加载峰值、首译后稳定占用、单会话请求峰值、第二会话增量及释放后占用。Apple 报告进程内存占用，Android 同时记录 PSS，跨平台不直接比较不同口径的数值。

### 5.2 按收益验证优化

| 顺序 | 改动与理由 | 保留条件 |
|---|---|---|
| 1 | INT8 常驻，按需反量化 Embedding，复用候选投影和每层 K/V | 同一批每层只准备一次。记录模型副本数量、加载峰值和首次解码耗时 |
| 2 | 复用连续工作空间、位置编码、掩码、候选位图、线性层与注意力临时缓冲 | 预热后固定形状的逐 token 数学计算不新增堆分配，长短输入交替时无持续增长 |
| 3 | 分开测单句解码 GEMV 和编码 GEMM，评估预打包、内存布局与 RTen | 比较 `M = 1/8/32/128`、三种 D、FFN、实际候选宽度。计入预打包时间、峰值与常驻副本 |
| 4 | 对仍占主要耗时的算子做 ARM64 NEON、DotProd、I8MM 分派，按需融合反量化和 Bias | 强制各路径对照标量版，运行时检测支持情况。旧设备可安全回退，发布包不得全局启用开发机专有指令 |
| 5 | 权重只读映射、按内存预算分块、批处理和有限并发 | 与普通字节加载、单会话和单线程分别对比。保证文件不可原地替换或截断，无法保证生命周期时使用自有字节 |
| 6 | 视需求扩展 x86_64 AVX2、VNNI 和 WASM SIMD | 每个平台单独做数值、二进制兼容和性能验证，保留通用回退 |

西英模型三文件合计 35.30 MiB。单份 `32000 × 384` 嵌入表从 INT8 展开到 FP32 会从 11.72 MiB 增至 46.88 MiB。该样本按 FP32 顺序检查过全部 186 个不同嵌入整数值，重新量化后整数一致，但原倍率约为 `111.870918`，重算后约为 `111.870926`。优化时可尝试复用整数，须验证重算倍率和完整输出，不能推广到尚未检查的模型。

单段 128 个源 token 时，4 层 FP32 交叉注意力 K/V 约为 `2 × 4 × 128 × 384 × 4 = 1.5 MiB`，SSRU 单元状态约为 `4 × 384 × 4 = 6 KiB`。优先调查权重副本、词表和临时分配。西英完整输出投影每步需 `384 × 32000` 次乘加，选取候选后为 `384 × 候选数`。这些是尺寸和计算量估算，实际收益以端到端数据为准。

### 5.3 初始预算

以下为 P0 取样后复核的工程目标，均未实测。先以 ARM64、西英、单工作线程、单会话和固定语料为准。为 64K 词表、多个模型和并发另设预算。

| 指标 | 目标及测量方法 |
|---|---|
| 常驻增量 | 首译后空闲稳定时不超过 65 MiB |
| 单会话峰值增量 | 包括模型在内不超过 85 MiB，与常驻目标均相对同一空进程，不能相加 |
| 热态速度 | 首轮优化后目标内容 token/s 达原生的 80% 以上，后续争取持平或超过。短句 P95 单列，不能用批量吞吐代替 |
| 产物体积 | 单架构去符号发布二进制的核心代码增量争取不超过 5 MiB，以相同宿主链接前后差值衡量，排除模型 |
| 持续运行 | 手机真机连续翻译 5～10 分钟，比较首尾窗口的吞吐、延迟、内存、热状态和可获得的能耗数据 |

每项优化单独记录改动前后提交、命令、配置、三轮原始统计摘要和回归结果。收益落在测量波动内时不引入额外复杂度。若预算无法满足，先报告瓶颈、实际差距和可选取舍再调整目标。

## 6. 分阶段计划

建议按 P0 → P1 → P2/P3 → P4 → P5 → P6 → P7 执行。P2 与 P3 在 P1 固定权重视图后可以并行。P1 起就检查移动端编译，P4 首次翻译后尽早在真机试跑，P7 完成包装与正式验收。每阶段交付可独立复核的代码、测试、运行命令、实际结果和未解决的问题。

### P0 固定基线与对照工具，2～3 个工作日

- **P0.1** 按第 8 节复现西英原生 CLI，核对文件哈希和 6 个请求。扩展到至少 100 条固定请求，分别记录单句、同请求多段与固定批次的输入和输出。自编 UTF-8 语料按第 8.3 节的 JSONL 格式保存，另存组批和版本清单。为性能测试准备逐行输入的 `es.txt`。
- **P0.2** 在 `tools/` 建立常驻原生基准驱动，关闭译文缓存。提供按样例、层、时间步筛选的诊断开关，优先输出分词 ID、候选 ID、首层输出、首步 logits 和目标序列。需要改动上游时以单独可复现的开发补丁保存，核对分发许可。
- **P0.3** 按第 5 节测单线程原生基线，记录内存、冷启动、热态延迟和吞吐。评估现有 Rust 方案可借鉴的部分、依赖风险和兼容性差异。

**验收**　重复执行得到相同的固定期望结果。能从原始请求追到首个解码步，能区分首次加载和热态计算。形成一份供后续优化复用的基准报告。

### P1 建立 Rust 工程与模型检查，3～5 个工作日

- **P1.1** 初始化 Workspace、核心库、CLI、Apache-2.0 许可文本、错误类型和基础测试。确定可用包名、Rust 最低支持版本与支持平台。
- **P1.2** 先提供 `Model::from_dir`、`Model::from_bytes` 和 `model.info()`，实现容器解析、结构校验、权重绑定和候选表读取。用合成的最小二进制覆盖损坏输入，再运行真实模型。
- **P1.3** 提供 `inspect`，输出结构、词表布局、参数量、各类型条目数和配置摘要。添加移动端目标编译检查，提前发现原生依赖和工具链限制。

**验收**　西英两种入口的元数据一致，逐项符合第 8 节，错误模型无法进入推理。未准备 `references/` 的干净环境可以构建 Rust 库并运行合成数据测试。

### P2 实现分词、分段与候选集，3～5 个工作日

- **P2.1** 用真实词表对照 SentencePiece 归一化、编码、解码、源范围和特殊符号。记录选用的实现及其限制。
- **P2.2** 实现分句、分段、补 EOS、逻辑批次、候选双向映射和文本拼接。提供 `tokenize`，允许将 ID、边界及候选集与原生输出逐项比较。

**验收**　核心语料分词、候选 ID 和顺序完全相同。覆盖空白、Unicode、字节回退、分段边界、共享与独立词表。用合成批验证拆批及顺序还原。

### P3 实现可对照的数学算子，5～8 个工作日

- **P3.1** 完成标量量化、INT8 GEMM/GEMV、FP32 矩阵乘法、Bias、归一化、激活、残差、嵌入和位置编码。小型手算样例与真实层输入同时测试。
- **P3.2** 接入候选 Rust 算子做同输入对比，覆盖对齐、非整块尾部、饱和边界、权重转置、无偏置、零点修正和按列选取。记录未通过的配置及回退方式。

**验收**　满足第 4 节的整数和浮点判据。可强制使用标量路径逐项复现，优化路径不能成为正确性测试的唯一参照。

### P4 打通西英翻译，7～12 个工作日，目标 0.1.0

- **P4.1** 实现多头注意力、FFN、残差与归一化。依次对齐嵌入、第一层、全部六层 Encoder 及交叉注意力 K/V。
- **P4.2** 完成 SSRU、四层 Decoder、候选投影、贪心搜索和反分词。先复现首步，再固定目标前缀逐步验证，最后让模型自主生成至停止。
- **P4.3** 实现 `model.translator()`、`Translator::from_dir`、`translate` 和 `translate_detailed`，接入 CLI。先支持单段及同请求多段，逻辑批次可逐段执行，保持候选集和上限一致。加入失败后的会话复用测试。

**验收**　用户能直接运行第 1 节示例。至少 100 条固定西英请求（含第 8 节的 6 条）从公开入口通过，记录模型版本、输入、输出和停止原因。首个版本只声明已验证的模型与平台。

### P5 扩展模型和词表兼容，4～7 个工作日，目标 0.2.0

- **P5.1** 按第 3 节顺序引入其余五个模型，为每个版本准备整套文件清单、原生预期及边界样例。先测试 `tiny`，再测试双词表、64K 词表、`base` 和旧版元数据。
- **P5.2** 消除针对西英固定形状、词表编号和权重名称的假设。用英中双词表验证源 ID 不会被直接加入目标候选集。检查中英两个版本可分别加载、切换和释放。

**验收**　六个版本各自通过真实模型的加载、分词、翻译和重复调用测试。兼容表分别标记“已检查结构”“已通过翻译”“已通过设备验证”，其余注册表条目保持未验证状态。

### P6 优化 ARM64 推理，7～15 个工作日，目标 0.3.0

- **P6.1** 实现 `benchmark` 和算子基准，先用第 5 节口径量出 Rust 各阶段瓶颈，再按内存、GEMV、GEMM、SIMD 的优先顺序逐项验证。若实际热点顺序不同，以测量数据为准。
- **P6.2** 完成显式 `translate_batch`、工作区复用和多会话隔离。比较不同批大小、内存预算、单线程与有限并发。禁止会话线程池与算子线程池无控制地嵌套。
- **P6.3** 在 Apple Silicon 和至少一台 ARM64 手机做性能预验收。对超预算项保留定位数据和后续行动，发布资料使用实测数字。

**验收**　标量、默认后端与可用的特化路径都通过固定回归。提供逐项前后对照和原生基线比较，明确是否满足第 5 节预算。存在未解释的正确性退化时禁止默认启用该优化。

### P7 移动端交付与开源准备，5～10 个工作日，目标 0.4.0

- **P7.1** 按第 7 节提供 C ABI、Swift 和 Kotlin 封装。验证宿主传入字节及路径、异步取消、错误映射、并发与资源释放。
- **P7.2** 用 XCFramework 和 AAR 各自构建最小示例应用。在 iPhone、Android ARM64 真机和 macOS 上断网运行相同西英模型，并对照英中和中英版本。
- **P7.3** 整理安装文档、兼容矩阵、许可证清单、基准报告和发布包清单。在干净环境验证源码包、移动端产物和示例。公开发布单独执行。

**验收**　从最终包装接口完成翻译，首译、重复调用、失败恢复、取消、切换模型和持续运行均有真机数据。交叉编译或模拟器结果单独记录，不能代替真机通过。

上述 36～65 个工作日是单人串行估算。分词偏移兼容、原生中间结果提取、ARM 内核适配和设备可用性是主要不确定因素。P0 与 P4 结束时根据证据重估工作量。

### 后续版本

| 版本 | 开放条件与范围 |
|---|---|
| 0.5.0 | 按[两阶段计划](translation-engine.md#交付顺序)先取得六条路线的最终译文质量和三端内存、延迟实测，再开发独立管理库及正式 SDK。双驻留达标的配置不开发分阶段调度 |
| 0.6.0 | 根据需求补充 Intel Mac、Linux、Windows、WASM 和多线程吞吐优化。对每个平台重复兼容和性能验证 |
| 1.0.0 | 固定 Rust API、错误语义、C ABI 版本策略和兼容范围，提供升级说明、可复现基准及支持周期。HTML、对齐和质量估计另行评估 |

## 7. 平台与发布

### 7.1 移动端共用一套 C ABI

Swift 直接调用 Rust 核心提供的 C ABI，Kotlin 经 JNI 调用。鸿蒙目前只有测试桥接，正式 ArkTS/N-API 封装与新增引擎句柄见[跨端接口](translation-engine.md#3-跨端接口)。下表保留现有单模型契约。Android 桥接层显式转换 Java UTF-16 字符串或传递标准 UTF-8 字节数组，不能将 JNI 的 Modified UTF-8 直接当作标准 UTF-8。往返测试覆盖 Emoji 和内嵌零字节。

| 能力 | 接口草案与约束 |
|---|---|
| 加载和销毁 | `tr_model_load`、`tr_model_load_from_memory`、`tr_model_free`。模型和会话使用不透明句柄。内存入口复制到库拥有的存储或显式转移所有权，不能保留短生命周期的宿主指针 |
| 会话和翻译 | `tr_session_create`、`tr_translate`、`tr_translate_batch`、`tr_session_free`。输入为 UTF-8 指针与长度，支持内嵌零字节。校验空指针、长度和编码。调用期间保持句柄有效，禁止并发使用同一会话 |
| 结果与错误 | 输出状态码、长度和库拥有的结果对象，使用 `tr_result_free` 配对释放。错误码稳定，消息供诊断。Rust panic 不得跨越 FFI 边界，明确各对象的所有权和销毁顺序 |
| 取消 | 使用请求独立的取消句柄，允许另一线程发出取消。分段、编码层和解码步之间检查。请求退出后再释放句柄。迟到的取消信号不得影响下一次请求 |

- **Apple**　优先 `aarch64-apple-darwin`、`aarch64-apple-ios`、`aarch64-apple-ios-sim`。用 `staticlib`、C 头文件、XCFramework 和 Swift Package Manager 提供 `try await translator.translate(text)`。核对设备、模拟器切片及后台执行。见 [Rust iOS 目标说明](https://github.com/rust-lang/rust/blob/main/src/doc/rustc/src/platform-support/apple-ios.md)。
- **Android**　优先 `aarch64-linux-android`，后续按需要补充模拟器目标。用 NDK 构建 `cdylib`，经 JNI、Kotlin 协程和 AAR 提供 `translator.translate(text)`。检查所有原生库的 ELF 段和最终 APK 的 ZIP 对齐，在 16 KB 页环境运行。见 [Rust Android 目标说明](https://github.com/rust-lang/rust/blob/main/src/doc/rustc/src/platform-support/android.md)及 [Android 16 KB 页支持](https://developer.android.com/guide/practices/page-sizes)。
- **设备验收**　在 UI 线程之外加载和翻译。断网冷启动，连续翻译、后台切换、内存压力、取消后重试和反复销毁。对照公开 Rust API 的输入输出，记录系统、设备、架构、模型、线程和包版本。

### 7.2 开源与许可证

- 自研 Rust 文件与包装代码使用 [Apache-2.0](https://www.apache.org/licenses/LICENSE-2.0.txt)，放置完整 `LICENSE`，设置 Cargo `license = "Apache-2.0"`。审查第三方版权、修改说明和需要保留的 NOTICE，形成 `THIRD_PARTY_NOTICES.md`。
- [Mozilla 官方说明](https://github.com/mozilla/translations/blob/69c16b73f5e907466799d79e14b8df2241479c41/README.md)将模型文件按 MPL-2.0 分发。模型默认外置，标明来源、许可证和版本。若另行分发模型或 MPL 覆盖文件，核对相应声明和源文件获取义务，见 [MPL FAQ](https://www.mozilla.org/en-US/MPL/2.0/FAQ/)。
- 参考仓库、补丁、子模块和数据分别核对许可。Marian Fork 的 MIT 声明、SentencePiece 和 Ruy 的 Apache-2.0 声明均按实际复用范围处理。特别检查 ssplit-cpp 的 LGPL-2.1 前缀数据，默认不打包。项目声明与 Mozilla 官方的关系，避免暗示官方背书。

### 7.3 开发与发布检查

以下检查在相应 crate 和命令落地后执行。从仓库根目录运行，核心库与 CLI 使用暂定包名。CLI 的 `translate` 一次读完标准输入，标准输出仅写译文。默认遵循简易接口，超限时退出码非零，标准输出留空。`translate --detailed` 走详细接口，保留达到上限时的译文，停止原因写入标准错误。与原生对照超限样例时使用详细模式。

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo doc --workspace --no-deps
cargo build --workspace --release

cargo run --release -p translations-cli -- inspect --model references/models/es-en
printf '%s' 'Hola, mundo.' | cargo run --release -p translations-cli -- tokenize --model references/models/es-en
printf '%s' 'Hola, mundo.' | cargo run --release -p translations-cli -- translate --model references/models/es-en
cargo run --release -p translations-cli -- benchmark --model references/models/es-en \
  --input crates/translations/tests/fixtures/es.txt --threads 1 --warmup 10 --iterations 100
```

- 普通 PR 运行离线构建、单元测试、格式、Clippy、文档、合成数据集成测试和许可证检查。真实模型作业锁定模型版本与校验值，至少覆盖 ARM64 原生对照。更大兼容矩阵、模糊测试和长时间性能对照独立运行。
- 对外 README 提供快速开始、已验证平台、兼容表和离线使用示例，建议同时提供英文和中文。补充 `CONTRIBUTING.md`、`SECURITY.md`、版本记录和可复现的基准说明。
- 发布候选执行 `cargo package --list -p translations` 和 `cargo publish --dry-run -p translations`，验证干净项目可以使用打包后的库。排除权重、上游仓库、临时张量、私有语料、测试缓存和无关补丁。核对 crates.io、GitHub Releases、XCFramework 和 AAR 的版本与校验值。

## 8. 基线复现

### 8.1 固定版本和文件

- 参考源码为 [Mozilla Translations `69c16b73`](https://github.com/mozilla/translations/tree/69c16b73f5e907466799d79e14b8df2241479c41)，配合仓库内的 [macOS ARM64 补丁](../patches/mozilla-translations-macos-arm64.patch)。CLI 报告 Marian `v1.9.56`，模型内嵌导出版本为 `v1.12.14`，两者分开记录。
- 注册表快照 SHA-256 为 `f97922f99bd6b8430be3df633ad0cef14b974c56aadf593fe933a28905a3d2df`。线上 JSON 会变化。以下固定版本可直接按公开存储路径定位，避免以最新记录覆盖已有期望。
- [模型导出规则](https://github.com/mozilla/translations/blob/69c16b73f5e907466799d79e14b8df2241479c41/pipeline/quantize/export.sh)对应的路径为 `https://storage.googleapis.com/moz-fx-translations-data--303e-prod-translations-data/models/<方向>/<版本>/exported/<文件名>.gz`。每组文件保持同一版本目录。

| 方向与渠道 | 版本目录 |
|---|---|
| es-en | `retrain_hr_HbNjJ60BTwmVTbhfFxuduA` |
| da-en | `spring-2024_U1vVpsWWT-K4L9pRfP1K1g` |
| en-zh | `llmaat_finetune10M_qe8_f2_ByQcSxGXQRqGi-UTxYE43g` |
| zh-en Android | `cjk_retrain_base-memory_cNY_yaJCStGwnTeXgW8A5w` |
| zh-en Desktop | `cjk_icu_base_LQeOIbF7Sbq3XA8lsRPotw` |
| tr-en | `statmt_xxxxxxxxRxSxxxxxxxxxxA` |

首次准备西英模型时，从项目根目录执行下面的命令。仅在新目录下载，已存在时可直接在该目录执行 `shasum` 校验段。权重哈希与官方记录一致，另外两项为本地实测。

```sh
(
  set -e
  mkdir -p references/models
  mkdir references/models/es-en
  cd references/models/es-en
  base=https://storage.googleapis.com/moz-fx-translations-data--303e-prod-translations-data/models/es-en/retrain_hr_HbNjJ60BTwmVTbhfFxuduA/exported
  for file in model.esen.intgemm.alphas.bin vocab.esen.spm lex.50.50.esen.s2t.bin; do
    curl --fail --location --silent --show-error --retry 2 --output "$file.gz" "$base/$file.gz"
    gzip -dc "$file.gz" > "$file"
  done
  shasum -a 256 -c <<'SHA256'
4aed7734152ae0045d1a69ae49c86cfda18f53c61f90e95e1d1de1c7c7c3b033  model.esen.intgemm.alphas.bin
5ae254fa9b15aa182e70fd2a6186b1333c63a29a48043a9224c6aa4fcac058ad  vocab.esen.spm
e2610211d3b9577d012638fe7e7e74ed7b4b708ce96b9e792e67c282a6492daa  lex.50.50.esen.s2t.bin
SHA256
)
```

`inspect` 应报告权重文件 31,561,787 字节、31,248,966 个模型参数、容器 v1、253 个条目，其中 70 个 `intgemm8`、182 个 FP32 和 1 个 `special:model.yml`。数据区从第 16,384 字节偏移开始。候选表参数为 50/50，含 32,001 个偏移和 1,095,048 个目标 ID。条目数量和数据偏移只用于本样本断言。

### 8.2 准备 macOS ARM64 参考环境

已有原生构建和模型时先核对版本与哈希，直接使用第 8.3 节。以下为首次复现路径，需要 Git、Apple Clang、CMake、Ninja 和已安装的 Apple SDK。从项目根目录运行，使用全新的 `references/translations` 目录，避免重复应用补丁。

```sh
mkdir -p references
git clone https://github.com/mozilla/translations.git references/translations
git -C references/translations switch --detach 69c16b73f5e907466799d79e14b8df2241479c41
git -C references/translations submodule update --init --recursive --jobs 4 -- \
  inference/3rd_party/ssplit-cpp \
  inference/marian-fork/src/3rd_party/sentencepiece \
  inference/marian-fork/src/3rd_party/ruy \
  inference/marian-fork/src/3rd_party/simd_utils
patch -p1 -d references/translations < patches/mozilla-translations-macos-arm64.patch

GIT_CONFIG_COUNT=3 \
GIT_CONFIG_KEY_0=submodule.active GIT_CONFIG_VALUE_0=inference/marian-fork/src/3rd_party/ruy \
GIT_CONFIG_KEY_1=submodule.active GIT_CONFIG_VALUE_1=inference/marian-fork/src/3rd_party/sentencepiece \
GIT_CONFIG_KEY_2=submodule.active GIT_CONFIG_VALUE_2=inference/marian-fork/src/3rd_party/simd_utils \
cmake -S references/translations/inference -B references/translations/inference/build -G Ninja \
  -DCMAKE_BUILD_TYPE=Release -DCMAKE_POLICY_VERSION_MINIMUM=3.5 \
  -DCOMPILE_CPU=ON -DCOMPILE_CUDA=OFF -DUSE_FBGEMM=OFF -DGIT_SUBMODULE=OFF \
  -DCOMPILE_TESTS=ON -DCOMPILE_UNIT_TESTS=ON
cmake --build references/translations/inference/build --parallel 6 --target \
  translator-cli run_annotation_tests run_cache_tests run_quality_estimator_tests \
  run_html_tests run_xh_scanner_tests
ctest --test-dir references/translations/inference/build --output-on-failure
```

上游五个测试套件覆盖标注、缓存、质量估计、HTML 和扫描器。真实模型翻译需要另外执行。按第 8.1 节准备模型后，在 `references/models/es-en/` 下准备 `config.yaml`。

```yaml
models: [model.esen.intgemm.alphas.bin]
vocabs: [vocab.esen.spm, vocab.esen.spm]
shortlist: [lex.50.50.esen.s2t.bin, false]
beam-size: 1
normalize: 1.0
word-penalty: 0
max-length-break: 128
mini-batch-words: 1024
workspace: 128
max-length-factor: 2.0
skip-cost: true
cpu-threads: 0
quiet: true
quiet-translation: true
gemm-precision: int8shiftAlphaAll
alignment: soft
```

### 8.3 首批验收请求

从项目根目录运行。该命令只启动一个原生工作线程，两个输入行属于同一次调用。

```sh
printf '%s\n' 'Hola, mundo.' 'Esta es una prueba de traducción.' |
  references/translations/inference/build/src/app/translator-cli \
    --model-config-paths references/models/es-en/config.yaml --cpu-threads 1
```

下面是以同一配置逐个请求获得的原生结果，每行是独立的 JSON 对象。`\n` 和 `\t` 代表实际换行与制表符。P0 将其作为首批回归样例，验证时比较完整字节串。

```jsonl
{"input":"Hola, mundo.","output":"Hi, world."}
{"input":"Esta es una prueba de traducción.","output":"This is a translation test."}
{"input":"Hola, mundo.\nEsta es una prueba de traducción.\n","output":"Hi, world.\nThis is a translation test.\n"}
{"input":"","output":""}
{"input":"  \t\n","output":""}
{"input":"  Hola, mundo.  \n","output":"  Hi, world.  \n"}
```
