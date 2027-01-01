# 分词实现与原生对照

核心库处理[模型版本锁](../tools/compat/models.lock.json)中的 SentencePiece Unigram 配置。采用独立的有界 Rust 读取、归一化和编码流程，发布包不链接 C++，不携带分句前缀数据。换用第三方实现前须重新通过分句、归一化、分词 ID、原文区间、反分词和翻译回归。

## 词表约束

[词表加载器](../crates/translations/src/tokenizer/mod.rs)支持 `nmt_nfkc` 和 `user_defined`、默认空白处理、可选字节回退和自定义 EOS、UNK。两种归一化都必须提供有效的 `precompiled_charsmap`。151 个版本的 158 张词表中，前者有 137 张、3 种内嵌映射，后者有 21 张、2 种内嵌映射。运行时始终读取该词表的实际映射。Unicode 分句分类表与这些归一化规则各自独立。

加载器拒绝其他分词算法、大小写改写、后置空格、额外反归一化规则及缺少字节项的回退配置。对每张词表限制为 8 MiB、65,536 个词条、64 个用户符号，单个词条、映射结果和未知字符的替代文本分别最多 256 字节。字典按原 ID 将词条连续存放，单独保留有序 ID 索引，避免为每个词条反复分配字符串。

`cargo test -p translations tokenizer` 的合成词表使用不同于真实西英样本的 EOS 与 UNK 编号，并覆盖逐字节截断、字段变异、长度溢出、非法 UTF-8、重复词条、非有限得分、错误的归一化映射和资源上限。词表结构校验无法判断同尺寸的不同模型是否匹配，使用固定版本时还需按文件清单校验整套文件。

输入原文与单句归一化结果分别最多 1 MiB，单次最多 4,096 段。任一限制触发时返回资源超限错误。分句器按固定原生版本处理 UTF-8、标点、编号脚注与前导空白。原生 PCRE2 的 `Other_Letter` 判断使用 UTF-8，大小写判断使用单字节模式，因此 `A. él.` 拆成两句，`A. el.` 保留一句。Rust 实现保留此差异。字符类别由 Unicode 16.0 表提供，系统 PCRE2 使用其他 Unicode 版本时，新收录字符可能有分类差异。

## Rust 回归

从根目录执行以下命令。第一个命令包含固定西英词表测试，最后一个命令需要准备[原生诊断驱动](../tools/native/build.py)。

```sh
cargo test --offline --release -p translations tokenizer -- --include-ignored
cargo build --release -p translations-cli
python3 tools/regression.py --rust tokenize
```

2026-12-30 在 macOS ARM64 上对照西英 114 个请求和 6 个显式批次。另用七张实际词表分别对照上述 114 个输入、10 个 Unicode 边界输入和 300 个混合字符输入，核对分句、分段、ID 和原始范围。额外字串只验证分词，未将跨语言输入计入真实翻译兼容表。测试复现过两个易错点，均已固定回归。

- 带变体选择符的 `a。\u{fe0f}”さ` 保留一句，`a。\u{fe0f}中文` 切为两句。
- `xAAA` 的西英词 ID 是 `[1766,10649,398,0]`，最后一项为源 EOS。上游 Unigram 普通词和用户符号均以双精度计算候选分数，与已有单精度最优值比较后再存为单精度。提前舍入会把第二、三项交换。

## 原生参考

先按[基线复现说明](design.md#82-准备-macos-arm64-参考环境)构建，再从根目录运行。参考程序只用于受信的测试模型与 UTF-8 输入。

```sh
sh tools/tokenizer/build.sh
printf '%s\n' 'Hola, mundo.' 'Esta es una prueba de traducción.' '🧪' 'Á Ａ' \
  '__source__ __target__ __done__ __start__ __end__' |
  target/tokenizer-reference references/models/es-en/vocab.esen.spm
```

每条 `sentences` 记录包含归一化文本、`[id, begin, end]` 数组和反分词结果。区间是相对整份输入的 UTF-8 半开字节区间。此处尚未切段或补 EOS。西英样本 `retrain_hr_HbNjJ60BTwmVTbhfFxuduA` 的 `Hola, mundo.` 得到 `▁Hola,▁mundo.`、`[[13476,0,4],[263,4,5],[507,5,11],[264,11,12]]`，解码为 `Hola, mundo.`。单独输入 `🧪` 时得到 `[[278,0,0],[247,0,0],[166,0,0],[174,0,0],[177,0,4]]`。前缀和前三个回退字节都不占原文区间。

- [Bergamot 文本处理](https://github.com/mozilla/translations/blob/69c16b73f5e907466799d79e14b8df2241479c41/inference/src/translator/text_processor.cpp)在原生平台使用 [ssplit-cpp](https://github.com/browsermt/ssplit-cpp/blob/a311f9865ade34db1e8e080e6cc146f55dafb067/src/ssplit/ssplit.cpp) 的每行一个段落模式。当前配置不加载前缀表。切分后对非空句编码，按 127 个内容 ID 切段，段尾追加源 EOS 及对应的零长度区间。换行和首尾空格由原文间隙保留。Firefox WASM 分句规则另计。
- [词表格式](https://github.com/browsermt/sentencepiece/blob/ae41b7740d7006596bb9257e83340b2620db9d00/src/sentencepiece_model.proto)允许逐模型指定特殊符号。实测七张词表均使用 `nmt_nfkc`，内嵌映射长度 237,561 字节，EOS 0，UNK 1，无 BOS。土耳其语版本关闭字节回退，其他版本有 256 个字节项和 5 个用户符号。英中模型两张词表的大小相同，ID 空间各自独立。
- [归一化](https://github.com/browsermt/sentencepiece/blob/ae41b7740d7006596bb9257e83340b2620db9d00/src/normalizer.cc#L75-L204)优先保留用户符号，再按内嵌映射最长前缀替换。归一化时建立原文字节映射，连续空白压缩、字符展开、组合字符和虚拟前缀会造成非一一映射。
- [Unigram 最优路径](https://github.com/browsermt/sentencepiece/blob/ae41b7740d7006596bb9257e83340b2620db9d00/src/unigram_model.cc#L600-L719)逐字符起点扫描，在同一终点仅用严格更高的得分替换。没有单字符条目时允许未知字符，得分为最小普通词分数减 10。[字节回退与解码](https://github.com/browsermt/sentencepiece/blob/ae41b7740d7006596bb9257e83340b2620db9d00/src/sentencepiece_processor.cc#L336-L624)让最后一个字节持有未知字符的原文范围。无回退时合并连续未知字符。

## Unicode 字符分类

[分句器](../crates/translations/src/tokenizer/split.rs)使用 Unicode 16.0.0 静态[分类表](../crates/translations/src/tokenizer/categories.bin)。按分句规则把通用类别合并为 8 类，保留末标点、十进制数字、其他字母、小写字母和组合标记等判断。每 256 个码位为一页，4,352 个单字节索引指向 155 个去重页。每个码位占 4 位，偶数码位在低半字节，整张表共 24,192 字节。

分类表随核心库源码分发，Cargo 离线编译时直接嵌入。维护时将官方 [DerivedGeneralCategory.txt](https://www.unicode.org/Public/16.0.0/ucd/extracted/DerivedGeneralCategory.txt) 放在项目的 `.tmp/` 下，从仓库根目录执行校验。生成器会先核对原始文件的 SHA-256。仅在需要重新生成时追加 `--write`，并保留 [Unicode 许可](../crates/translations/src/tokenizer/UNICODE-LICENSE.txt)。

```sh
python3 tools/tokenizer/categories.py .tmp/DerivedGeneralCategory.txt
cargo test --locked --offline -p translations --lib tokenizer::
```

## 候选依赖评估

### SentencePiece

2026-12-30 在 macOS ARM64 上用 `cargo info sentencepiece-rs` 核对 [0.2.2](https://crates.io/crates/sentencepiece-rs/0.2.2)。其 [Cargo 清单](https://github.com/Rayato159/sentencepiece-rs/blob/b55d256d395074d95c21e6a543ed3cda5c6896ad/Cargo.toml)声明 Apache-2.0、Rust 2024 版和零传递依赖，未声明最低 Rust 版本，源码含需要 Rust 1.88 的条件链。本地 Rust 1.99.1 可编译。所查[最近一次提交](https://github.com/Rayato159/sentencepiece-rs/commit/b55d256d395074d95c21e6a543ed3cda5c6896ad)为 2026-05-20，唯一一条[合并请求](https://github.com/Rayato159/sentencepiece-rs/pull/1)约 18 小时内响应合并。样本很少，难判断后续维护速度。

本地用 `rustc -O --edition=2024` 编译发布源码，以原生分句结果逐句调用 `normalize`、`encode_to_ids`、`decode_ids`。初始 114 个西英请求的 122 个非空句、1,615 个内容 ID 均与原生一致。该实验只比较分句后的三项结果。未将候选库纳入生产依赖，也未单独评测其移动端产物。

- [公开接口](https://github.com/Rayato159/sentencepiece-rs/blob/b55d256d395074d95c21e6a543ed3cda5c6896ad/src/processor.rs)没有原文偏移。[归一化](https://github.com/Rayato159/sentencepiece-rs/blob/b55d256d395074d95c21e6a543ed3cda5c6896ad/src/normalizer.rs)不返回映射，直接以自定义 Trie 消费的字节数切片。损坏的映射需要额外校验。
- [词表和 Unigram](https://github.com/Rayato159/sentencepiece-rs/blob/b55d256d395074d95c21e6a543ed3cda5c6896ad/src/model.rs)保留多份字符串和两套哈希表，在同一首字节下线性比较词条。西英词表中有 26,012 个词条以 `▁` 开头。测试时在同一实例上以一个空格连接 127 个 `Hola`，仅计 `encode_to_ids`，每轮 100 次的三轮平均单次耗时分别为 5.09、5.35、5.12 毫秒。该数据用于选型，端到端延迟另测。
- [ssplit-cpp 许可](https://github.com/browsermt/ssplit-cpp/blob/a311f9865ade34db1e8e080e6cc146f55dafb067/LICENSE.md)区分 Apache-2.0 代码与 LGPL-2.1 前缀数据。开发参考程序链接上游代码，未使用其前缀表。
