# 独立中转验证记录

本轮以 `570f9aa` 的[第一阶段验收要求](../translation-engine.md#6-实施与验收)为准。推理基线为 Mozilla Translations `69c16b73f5e907466799d79e14b8df2241479c41` 的 macOS ARM64 构建。所有结果来自本地测试模型、显式会话和测试桥。没有路由、缓存调度、跨请求合批或正式 SDK。

**当前结论**　两跳推理的分级正确性验证已经通过。双模型常驻在本次完成长测的 14 个设备与路线组合上都能跟上 500 ms 的字幕间隔。Android 另有 4 条路线、8 轮持续测试按要求暂停。产品预算和系统级内存压力等条件尚未核准，不能据此认定所有设备达标。

## 验收范围

- 基线提交 `570f9aa`，第一阶段代码、测试及首批验证记录提交 `7867242`。Mac M5、macOS 27.2.1、Rust 1.98.0。L4 两种模式各 11,188 组，非预期差异 0。L5 两种模式各 181,200 组，181,156 组正常输出摘要未变，44 组历史超限中 25 组补全、17 组触发重复保护、2 组仍超限。工作区 Release 含实模测试 58 项及旧 C ABI 检查均通过。
- Mac、Redmi K60 Ultra（Android 16）、HUAWEI Pocket 2（HarmonyOS 7.0）均通过两种后端、两种生成模式的 L2 和 L3。合计 1,152 组和 86,400 组，真机原始诊断与 Mac 逐字节相同。三端各通过 780 组单模型复测，动态库均导出 C 头文件所列 15 个符号。Rust 核心和 C FFI 的普通及构建依赖仅含工作区自身。
- [逐路线原始分数和评分签名](pivot-quality.json)记录两种模式的 Faithful 和 Guarded 的 Natural。口语样本按两跳逐条检查，尚无产品批准的真实 ASR 语料、母语评审或产品阈值。正式 SDK、路由、版本清单、装载预算和调度不在本次实现范围。
- 三端各完成 180 次独立冷加载及 36 轮热态基准。按用户要求，Android 在完成 4 轮持续字幕后暂停。设备上共 220 份完整记录，全部重新取回，逐份核对 SHA-256 和本地原始字段。中丹 Owned 中断轮未达到 5 分钟，保留待测状态。Android 测试进程、调度进程和本次设备临时目录均已清理，不自动重启。Mac 和鸿蒙各完成 12 轮持续字幕，鸿蒙临时 HAP 已核实卸载。

## Rust 调用

```rust
use std::sync::atomic::AtomicBool;
use translations::{Model, PivotOptions, Spacing, pivot, pivot_detailed, to_pivot, from_pivot};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut first = Model::from_dir("references/compat/models/zh-en--cjk_retrain_base-memory_cNY_yaJCStGwnTeXgW8A5w")?.translator()?;
    let mut second = Model::from_dir("references/compat/models/en-da--spring-2024_XUm0Ij8WSfabkKeKA_Xv_g")?.translator()?;
    let cancel = AtomicBool::new(false);
    let options = PivotOptions {
        source: Spacing::Compact,
        target: Spacing::Space,
        ..Default::default()
    };
    let input = ["明天见。"];
    let complete = pivot(&mut first, &mut second, &input, options, &cancel)?;
    let detailed = pivot_detailed(&mut first, &mut second, &input, options, &cancel)?;
    assert_eq!(complete[0], detailed[0].text);
    let intermediate = to_pivot(&mut first, &input, &cancel)?;
    drop(first);
    assert_eq!(from_pivot(&mut second, intermediate, options, &cancel)?, detailed);
    Ok(())
}
```

单条请求传一个元素。两个会话的生成模式须相同。默认会话用 Guarded，`PivotOptions` 默认 Natural，未给出目标排版策略时保留原始间隙。测试参数将 `zh / zh_hant / ja` 设为 Compact，`th` 保留原间隙，其余按空格分句。Mozilla 对照显式设为 Faithful。普通入口只交付全批完整结果，详细入口支持逐项 UTF-8 字节，按原索引返回状态、两跳停止原因、缺失父段、原文和英文范围、重切子段及间隙。故障项不向应用返回中转英文。取消和累计资源超限作用于整批。

目录入口默认用 Owned。ARM64 macOS、Android 和鸿蒙的 `unsafe Model::from_mapped_dir` 仅供验证已校验、不可变且可持续访问的安装。必须持有安装读取权直到最后一个模型和会话退出，禁止原地改写或截断。仅建立失败的 `Error::Io("mmap", _)` 可由调用方在重新核算预算后尝试 Owned。损坏文件不能回退，映射后失去访问权可能造成进程级故障。

## 目标语言质量

每条路线取 FLORES-200 `devtest` 的全部 1,012 行，逐行核对源语和[最终目标语映射](../../tools/compat/corpus_languages.json)。一行一个请求。SacreBLEU 2.5.1 保留大小写，BLEU 用指数平滑，中文用 `zh`，日语用 `ja-mecab-0.996-IPA`，丹麦语和德语用 `13a`。chrF 使用 1～6 阶字符、β 为 2、忽略空白。分数均为整套语料得分，失败行按空字符串计入。不同目标语言的分词不同，比较同一条路线的变体更有意义。

| 路线 | Guarded Natural BLEU | chrF | 完整条数 | 完整率 | 只计完整条目的 BLEU / chrF | Mozilla Faithful BLEU / chrF | Mozilla 超限条数 |
|---|---:|---:|---:|---:|---:|---:|---:|
| 中 → 日 | 24.14 | 32.77 | 1,012 | 100% | 24.14 / 32.77 | 24.14 / 32.77 | 4 |
| 日 → 中 | 29.48 | 25.50 | 1,012 | 100% | 29.48 / 25.50 | 29.48 / 25.50 | 0 |
| 中 → 丹 | 21.47 | 52.05 | 1,012 | 100% | 21.47 / 52.05 | 21.47 / 52.05 | 3 |
| 西 → 德 | 20.14 | 52.51 | 1,012 | 100% | 20.14 / 52.51 | 20.14 / 52.51 | 0 |
| 阿 → 日 | 24.56 | 32.46 | 1,012 | 100% | 24.56 / 32.46 | 24.56 / 32.46 | 0 |
| 韩 → 中 | 29.66 | 25.67 | 1,011 | 99.90% | 29.68 / 25.68 | 29.67 / 25.67 | 1 |

Guarded 的 6,072 条中，6,071 条完整。韩中第 244 行首跳重复引号，按保护规则停止，计重复 1、失败 1，未送第二跳。各路线长度截断、部分成功、仅 EOS 空段、跳过空段及重切均为 0。Mozilla 的 8 条超限保留原生部分译文。另有中日第 1,154 组第二跳一个段只生成 EOS，属于批量专项，未纳入 1,012 行质量分数。两种排版单独核对，同一组原始 ID、相同模型下，上表顺序分别有 5、1、143、0、106、159 条显示文字变化，Guarded 的 Faithful 和 Natural 两项分数保留两位小数均一致。

### 逐跳抽检

以下行号从 1 起算。[自编口语探针](../../tools/compat/pivot_spoken.json)每条路线另测半句、专名、日期、金额、否定句和语言名称。36 条均用原生两跳复核，单独保存记录。未收到产品批准的真实 ASR 语料，无法据此判断识别错误、断句或真实噪声的影响。

| 路线与样本 | 观察和定位 |
|---|---|
| 中日 FLORES 第 1 行 | 「我们现在有 4 个月大没有糖尿病的老鼠」首跳成了 `We are now four months old in mice`，把月龄的主语弄错。日语「現在、糖尿病のないマウスでは4か月齢ですが」仍缺明确主语。 |
| 日中口语第 2 条 | 「田中さんではなく、田村さんをお願いします。」首跳 `Mr. Tamura, not Mr. Tanaka, please.` 保留选择关系。末跳「塔穆拉先生,请不要,谢谢田中先生。」丢失了找谁的明确指向。 |
| 中丹口语第 3 条 | 「改到 6 月 12 日下午三点。」首跳 `Change to June 12 at 3 p.m.`，末跳 `Ændring til 12. juni kl.` 未给出时刻。原生和 Rust 均生成 EOS，生成完整率无法检出这类漏译。 |
| 西德口语第 2 条 | `Pregunte por Ana Ruiz, no por Ana Ríos.` 经 `Ask for Ana Ruiz, not Ana Ríos.` 得到 `Fragen Sie nach Ana Ruiz, nicht nach Ana Ríos.`，两个人名及否定关系均保留。 |
| 阿日口语第 2 条 | `أريد سامر، وليس سامي.` 首跳为 `I want Samer, not Sammy.`，日语「サマーが欲しいのはサマーではなく。」将两个名字合并成同一写法。 |
| 韩中口语第 6 条 | `독일어가 아니라 덴마크어입니다.` 首跳 `It's not German, it's Danish.` 失去语言类别的明确提示，末跳「不是德国人,是丹麦人。」把语言误判为国籍。 |

### 测试模型锁

仅使用[版本锁](../../tools/compat/models.lock.json)中下列明确组合，三端相同。原始记录保留完整方向、版本和文件摘要。组合用于跨端测试，不表示跨渠道产品授权。

| 方向 | 版本 |
|---|---|
| zh-en | `cjk_retrain_base-memory_cNY_yaJCStGwnTeXgW8A5w` |
| ja-en | `cjk_retrain_base-memory_NLRJLD_pQFyrvgKtbie2nA` |
| ko-en | `cjk_retrain_base-memory_QgYNtG3BTzKBFSV1wl06Pg` |
| es-en | `retrain_hr_HbNjJ60BTwmVTbhfFxuduA` |
| ar-en | `retrain_base-memory_X9fDxFreTOCslPKzb1CXTg` |
| en-ja | `llmaat_finetune10M_qe8_f2_ApiGGQIwTKuF9i_k3n9Q2Q` |
| en-zh | `llmaat_finetune10M_qe8_f2_ByQcSxGXQRqGi-UTxYE43g` |
| en-da | `spring-2024_XUm0Ij8WSfabkKeKA_Xv_g` |
| en-de | `retrain_hr_fix_names_SCgGhxUPQ2WAECHLRtzrMg` |

## 测试与复现

先在仓库根目录按[原生构建说明](../design.md#82-准备-macos-arm64-参考环境)准备上游构建，复用[版本锁](../../tools/compat/models.lock.json)对应的模型、FLORES 语料和 151 份历史直译基线。原生参考与诊断是两个进程，均调用 `BlockingService::pivotMultiple`。诊断补丁只作用在构建目录中的副本，在 `combine` 移动响应前读取英文、句段和第二跳重编码的字节范围。原始响应不同就停止记录。Guarded 对照的原生上限改为 3 倍，循环规则由 Python 独立计算，保护触发后按 ID 前缀核对，首跳失败必须没有第二跳计划。

下列命令使用本地模型和已有 Cargo 缓存。Python 评分工具只用于离线评测。新的中转及直译复测结果保存在 `references/compat/pivot/`，与历史 `native/`、`observed/` 及兼容性矩阵隔离。各端分开存放原始记录、构建指纹、查询和输出摘要。原生中转记录已存在但指纹不匹配时，录制工具拒绝覆盖。

```sh
python3 -B tools/compat/registry.py
python3 -B tools/compat/corpus.py --check
python3 -B tools/native/build.py
python3 -B tools/native/attention.py
sh tools/check-models.sh
sh tools/check-ffi.sh
python3 -Bu tools/compat/pivot_reference.py l2 l3 l4 -j 3
python3 -Bu tools/compat/pivot_run.py mac l2 l3 l4 -j 4
python3 -Bu tools/compat/pivot_audit.py mac l2 l3 l4
python3 -Bu tools/compat/pivot_run.py mac l2 l3 --backend mapped
python3 -Bu tools/compat/pivot_audit.py mac l2 l3 --backend mapped
cargo build --offline --locked --release --target aarch64-apple-darwin -p translations-cli
python3 -Bu tools/compat/pivot_direct.py -j 4
python3 -Bu tools/compat/pivot_audit.py mac l5
python3 -Bu tools/compat/pivot_recheck.py mac
uv run --with 'sacrebleu[ja]==2.5.1' python -B tools/compat/pivot_quality.py
python3 -Bu tools/compat/pivot_spoken.py
```

真机测试使用已授权的测试设备。Android 在随机创建的独立目录执行。鸿蒙使用无额外权限的临时调试包，拒绝覆盖同名应用。冷启动时仅重启本次安装的测试应用。测试结束移除临时目录或卸载该包。设备参数经 `adb devices` 或 DevEco 的 `hdc list targets` 取得。

```sh
for platform in android harmony; do
  if test "$platform" = android; then device="$ADB_SERIAL"; else device="$HDC_CONNECT_KEY"; fi
  for backend in owned mapped; do
    python3 -Bu tools/compat/pivot_run.py "$platform" l2 l3 --backend "$backend" --device "$device"
    python3 -Bu tools/compat/pivot_audit.py "$platform" l2 l3 --backend "$backend"
  done
  python3 -Bu tools/compat/pivot_recheck.py "$platform" --device "$device"
done
python3 -Bu tools/compat/pivot_bench.py mac
python3 -Bu tools/compat/pivot_bench.py android --device "$ADB_SERIAL"
python3 -Bu tools/compat/pivot_bench.py harmony --device "$HDC_CONNECT_KEY"
python3 -B tools/compat/pivot_summary.py mac android harmony
```

`pivot_summary.py` 缺少任何一轮都会拒绝生成全量验收结果。当前暂停状态用下列命令单独生成进度表。未完成项明确标为 `pending`，对应持续指标留空，已损坏或不足时长的记录仍会报错。

```sh
python3 -B tools/compat/pivot_summary.py mac android harmony --progress
```

Android 剩余 8 轮另行授权后可按下列范围复测。相同模型、输入和构建指纹可直接复用前 220 份记录。变更测试驱动或模型后，先核对构建指纹，避免混用不同版本的记录。

```sh
python3 -Bu tools/compat/pivot_bench.py android --device "$ADB_SERIAL" --phases stream --routes zh-da es-de ar-ja ko-zh
```

- [固定样本](../../tools/compat/pivot_cases.py)按行号与模型键生成。L2 选 24 对，覆盖 3 种架构、5 层解码、16K～64K、词表与嵌入共享的不同组合、无字节回退、RTL 和 CJK。日英第 276 行和维英第 162 行共 9 个超长组合单独测试。维英的 6 对只有在 3 倍恢复后才满足设计记录的宽度。
- L3 逐模式、逐后端、逐平台核对 7,200 组。每条要比对原始输出、两跳 ID、词元和句段范围、候选表、停止原因、成员、宽度、掩码及相同输入内部的段序。原生不同请求的等长段只有在同一批内才允许换位。设备回传再与 Mac 的完整 Rust 诊断逐字节比较。
- L4 每种版本组合按原生源标注选一条短句和一条实际多句的输入。全部 5,594 对只验证底层。简繁 5 对和 `no ↔ nb` 两对单独标记。L1 管理状态、产品拒绝、清单与新 SDK 合同均属于第二阶段，不计作已通过。
- L5 用 Faithful 对照 151 份直译基线。保留旧基线的全部 44 条历史超限输入，额外调用原生 3 倍直译并核验旧 Guarded 输出摘要。设备复测抽取每个版本首组和历史超限组，验证新加载路径与单模型行为。该抽样不能代替新的三端全量直译矩阵。
- [核心边界测试](../../crates/translations/tests/pivot.rs)和分词、推理模块的单元测试覆盖无源段、孤立输入失败、累计限制、在途取消、首跳会话提前释放、旧安装与新安装隔离、等长组批、真实超长、480 行位置编码、重切预算及字节还原。

## 双模型实测

下表每格按 **Owned / Mapped** 排列。加载指创建两模型及会话的 P50，热态是预热后整条双跳的推理延迟，持续 P95 从计划到达时刻计至交付，单位均为 ms。稳定占用和压力峰值按相对空进程的 MiB 增量计算。Mac 使用 `phys_footprint` 及其系统峰值，手机使用 PSS 和采样峰值。压力峰值含额外 32 MiB。数值用于同机同模型对比较。

[完整测量表](pivot-resources.csv)列出原版目录读取对照、各跳及总耗时、加载 P95、首译、RSS、映射页、缺页、能耗、首尾时间窗和释放后占用。各轮原始数据、逐条延迟与构建指纹保存在本地 `references/compat/pivot/bench/`。

| 设备 | 路线 | 加载 | 稳定占用 | 热态 P50 | 热态 P95 | 持续 P95 | 压力峰值 |
|---|---|---:|---:|---:|---:|---:|---:|
| Mac | 中日 | 38.16 / 31.68 | 105.34 / 21.58 | 3.75 / 3.74 | 4.47 / 4.43 | 25.29 / 26.52 | 137.88 / 54.12 |
| Mac | 日中 | 38.58 / 31.90 | 106.45 / 22.66 | 3.31 / 3.31 | 4.68 / 4.66 | 27.22 / 26.34 | 139.06 / 54.64 |
| Mac | 中丹 | 29.18 / 25.45 | 77.77 / 19.41 | 2.64 / 2.71 | 3.22 / 3.45 | 20.90 / 21.05 | 110.25 / 51.97 |
| Mac | 西德 | 22.36 / 17.35 | 75.31 / 15.05 | 3.62 / 3.59 | 4.80 / 4.80 | 31.21 / 25.47 | 107.67 / 47.52 |
| Mac | 阿日 | 27.85 / 23.29 | 88.53 / 16.55 | 4.28 / 4.32 | 5.52 / 5.55 | 27.65 / 28.82 | 120.98 / 49.00 |
| Mac | 韩中 | 37.81 / 31.37 | 105.69 / 21.89 | 3.36 / 3.39 | 4.59 / 4.64 | 26.95 / 25.69 | 138.53 / 54.41 |
| Android | 中日 | 113.33 / 79.43 | 105.50 / 95.81 | 13.92 / 14.26 | 15.99 / 16.37 | 20.47 / 20.42 | 137.06 / 127.11 |
| Android | 日中 | 118.42 / 80.28 | 108.30 / 98.54 | 12.79 / 13.23 | 16.46 / 17.14 | 21.04 / 20.76 | 138.91 / 129.12 |
| Android | 中丹 | 89.14 / 65.41 | 77.72 / 77.66 | 9.61 / 9.75 | 11.35 / 11.48 | 待测 / 待测 | 待测 / 待测 |
| Android | 西德 | 72.66 / 46.14 | 75.80 / 75.84 | 13.44 / 13.68 | 17.00 / 17.27 | 待测 / 待测 | 待测 / 待测 |
| Android | 阿日 | 88.78 / 57.85 | 88.72 / 79.09 | 15.17 / 15.36 | 19.34 / 19.68 | 待测 / 待测 | 待测 / 待测 |
| Android | 韩中 | 113.79 / 78.06 | 106.65 / 97.11 | 13.07 / 13.16 | 16.28 / 16.47 | 待测 / 待测 | 待测 / 待测 |
| 鸿蒙 | 中日 | 211.34 / 145.30 | 117.25 / 105.53 | 11.95 / 11.72 | 18.52 / 16.83 | 56.17 / 57.08 | 148.03 / 137.40 |
| 鸿蒙 | 日中 | 215.40 / 146.55 | 118.48 / 106.84 | 11.67 / 11.75 | 17.19 / 15.21 | 55.97 / 55.66 | 149.10 / 138.17 |
| 鸿蒙 | 中丹 | 167.92 / 123.68 | 89.63 / 89.67 | 7.99 / 7.95 | 9.63 / 9.62 | 156.54 / 154.16 | 121.08 / 120.51 |
| 鸿蒙 | 西德 | 137.94 / 85.00 | 87.00 / 87.33 | 11.77 / 12.14 | 19.75 / 18.56 | 57.67 / 59.17 | 117.97 / 118.26 |
| 鸿蒙 | 阿日 | 170.84 / 103.54 | 99.75 / 88.65 | 14.49 / 14.20 | 22.57 / 22.94 | 69.85 / 139.51 | 131.36 / 120.38 |
| 鸿蒙 | 韩中 | 210.52 / 146.65 | 117.68 / 105.47 | 11.92 / 10.67 | 17.44 / 14.27 | 159.88 / 123.37 | 148.35 / 137.45 |

### 持续字幕与双驻留

已完整测量 28 轮、16,800 条。每轮 600 条、5 分钟，两套模型各加载一次，期间没有重新加载模型。各轮均无积压、丢弃或超过 500 ms 的请求。下表的 P95 和内存取各端已完成轮次的最大值，不能当作未测组合的上界。

| 设备 | 已测路线 | 最差持续 P95，ms | 最长单条，ms | 施压峰值，MiB | 双驻留判断 |
|---|---|---:|---:|---:|---|
| Mac M5 | 六条 | 31.22 | 43.63 | footprint 139.06 | 已测两后端均跟得上，映射页仍需留工作集余量 |
| Redmi K60 Ultra | 中日、日中 | 21.04 | 42.82 | 采样 PSS 138.91 | 两条均跟得上，另四条待测 |
| HUAWEI Pocket 2 | 六条 | 159.88 | 208.28 | 采样 PSS 149.10 | 两后端均跟得上，需关注间歇负载的延迟尾部 |

Android 持续轮次读到的系统热等级均为 0，电池温度 25.1～30.0 °C。鸿蒙第一轮读到热等级 0～3，其余轮次均为 0，电池温度 18.0～29.0 °C。温度指电池传感器，不能代替芯片结温。进程峰值含额外施压，管理库尚未实现，无法直接推导其准入额度。没有正式内存、质量、P95 和功耗预算，表中 500 ms 仅为测试到达间隔。

## 资源测量口径

[性能驱动](../../tools/compat/pivot_bench.rs)使用单工作线程、Release、DotProd 和 Guarded Natural。固定每条路线第 1,013～1,112 组的 100 条时间字幕，每次检查完整状态与 Mac 对照译文。模型文件传输和 JSON 输出不计时。固定的加载对照单独从 `570f9aa` 提取并编译原始核心库。各后端各模型对按 10 个独立进程测加载，未清空操作系统文件缓存。首次推理和加载相加时排除中间采样开销。热态每轮预热 10 条、实测 100 条，交替后端共 3 轮。位置分位数使用从小到大排序后的第 `ceil(q × N)` 项。

持续测试每个模型对、后端单独运行 5 分钟，按单调时钟每 500 ms 送入一条字幕。两会话持续驻留，计时覆盖分词、推理、标注交接及排版。记录到达至交付、实际推理时间、首尾窗口、超期、积压与丢弃。第 300 条后触碰额外 32 MiB 私有内存，第 420 条后释放。Mapped 仅向本进程只读模型区域发送 `MADV_DONTNEED` 建议，记录返回状态、建议前后驻留、下一次推理及缺页。系统可以忽略该建议。此项测量可控内存压力，不能代替真实系统低内存告警、权限变化或设备锁屏。

[系统采样](../../tools/compat/pivot_memory.c)以每次空进程为基准，单位 MiB。Mac 记录 `phys_footprint`、RSS、脏页、压缩、文件映射对象中的干净页、进程缺页与实际 page-in、进程能耗计数。映射对象的缓存页可能已在内存中，不能和进程 RSS 相加。Android 和鸿蒙分别读取进程可见的 RSS、PSS、Private Dirty、Private/Shared Clean、权重文件映射页、minor/major faults 和可用的 I/O 计数。峰值 RSS 取系统高水位，PSS 只报采样最大值。各平台按本机口径对照。没有管理库记账数据，不能按映射长度推算实际节省。

### 如何解读加载与常驻数据

- 相对 `570f9aa`，Owned 的双模型加载 RSS 峰值在 Mac 少 4.30～14.64 MiB，Android 少 3.07～3.50 MiB，鸿蒙少 3.28～6.45 MiB。对应的加载中位数在 Mac 增加 1.50～3.77 ms，在 Android 增加 2.67～3.79 ms。鸿蒙各路线的变化为 −6.61～+0.22 ms。分块读取的主要收益是减小加载峰值。
- Mapped 在三端六条路线的加载中位数均低于 Owned，热态 P95 有升有降。中日双模型在 Mac 的稳定 `phys_footprint` 从 105.34 降到 21.58 MiB，RSS 从 105.47 降到 94.47 MiB。Android 的稳定 PSS 从 105.50 降到 95.81 MiB，Private Dirty 从 105.37 降到 21.61 MiB。中丹和西德在手机上的 PSS 相近，两者均须按实测工作集留出空间。
- 中日 Mapped 在 Android 和鸿蒙施压前的权重驻留分别为 74.07、73.06 MiB。建议回收后均降至 0，下一条恢复至 56.84、57.01 MiB，推理分别耗时 23.00、36.72 ms。Mac 同场景建议回收前后均有 83.78 MiB 文件对象页，不计为强制回收后恢复通过。各端均保留原始 I/O 计数，缓存页的重新映射不等于从物理存储重新读入整套文件。
- 鸿蒙中丹两轮持续字幕 P95 分别为 156.54 和 154.16 ms，热态均约 9.6 ms。两种后端分别有 130 和 104 条推理耗时超过 100 ms。首跳 P95 为 136.54 和 130.40 ms，第二跳为 19.49 和 23.43 ms，唤醒延迟 P95 为 1.50 和 1.52 ms。两种后端都出现长尾。韩中 Owned 的持续 P95 达 159.88 ms，阿日的 Mapped 从热态 22.94 ms 增到持续 139.51 ms。缺乏 CPU 频率、调度轨迹等证据，无法进一步归因。
- 鸿蒙测试包启动时，UI 和测试线程在同一进程运行，空进程基线之后的宿主初始化开销也可能计入增量。进程缺页计数会随线程退出回退。抽查西德 Owned，线程数从 20 降到 16 时，进程 major faults 从 8,109 降至 8,009，推理线程均为 100。两次进程值都等于当时各存活线程之和。总计抽取 53 组进程和线程读数，52 组两项均相等，另 1 组读取间 minor faults 相差 3。表中 `counter_decreases` 标出回退项，整轮差值留空，保留原始读数和紧邻回收的窗口。最后几轮曾只读抽样测试包的 `/proc` 线程数据。
- Mac 的系统进程能耗计数折算为每条约 5.48～12.74 mJ，包含测试进程开销。Mac 运行期间有电池与外接供电切换。手机连接调试线供电，电池温度、电量、鸿蒙电流和热等级只描述设备状态，无法分离翻译的净功耗。Android 使用 ADB 测试程序，鸿蒙使用调试 HAP。两者均不能直接估算眼镜续航。


## 第二阶段建议

1. Mac 优先验证固定计划下的双驻留和真实工作集预算，保留逐项详细交付。不要用映射的文件大小、模型档位或原始文本长度单独判定能否同时常驻。上表只有测试进程的增量，宿主自身和并发请求需要单独留量。
2. 默认继续使用 Owned。只在能保证不可变安装、访问权限和读取生命周期的配置上选择 Mapped。中日、日中、韩中优先核算映射收益，中丹、西德的手机 PSS 改善很小。阿日鸿蒙长尾需单独复核。补齐 Android 四条路线、后台和锁屏切换、系统真实低内存告警与功耗验证后再确定产品策略。
3. 暂不建设分阶段加载调度器。先确定各设备的 P95、内存和质量门槛，只有在两种后端都无法双驻留、且分阶段方案已证实可行时才考虑引入。六条路线的基线无法外推到其他模型对或眼镜。
4. 增加批准的口语和 ASR 回归集，优先检查时间缺失、数字、人名、否定和语言歧义。将“正常 EOS”和“关键信息无遗漏”分开评审。字幕保留部分结果及缺失段号，未正常结束的第一跳不继续传播。
