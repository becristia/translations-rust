# 第三方许可与来源

本项目是独立实现，与 Mozilla 无隶属或背书关系。自研代码按 [Apache License 2.0](LICENSE) 提供。第三方代码、外部模型与上游文件中的修改分别适用下列许可。分发 Rust 库、CLI 或移动端产物时请同时保留适用的声明与完整许可文本。

## Rust 依赖

推理库 `translations` 和 C 接口 `translations-ffi` 的普通依赖和构建依赖仅包含项目代码。命令行工具和测试的第三方依赖版本以 [Cargo.lock](Cargo.lock) 为准。支持 MIT 或 Apache-2.0 二选一的包，本文选用 Apache-2.0。Apache-2.0 全文见 [LICENSE](LICENSE)。

| 范围 | 组件与版本 | 采用的许可 |
|---|---|---|
| CLI 与测试 | [serde_json 1.0.157](https://crates.io/crates/serde_json/1.0.157)、[serde_core 1.0.230](https://crates.io/crates/serde_core/1.0.230)、[itoa 1.0.19](https://crates.io/crates/itoa/1.0.19) | Apache-2.0。serde_json 的 lexical 模块含 Alexander Huszagh 的衍生代码 |
| CLI 与测试 | [memchr 2.8.4](https://crates.io/crates/memchr/2.8.4)、[zmij 1.0.23](https://crates.io/crates/zmij/1.0.23) | MIT，原文见下文 |

Cargo 还锁定了当前默认依赖树未启用的 serde 1.0.230、serde_derive 1.0.230、proc-macro2 1.0.113、quote 1.0.47、syn 3.0.12、unicode-ident 1.0.27。上述代码均可选 Apache-2.0，unicode-ident 的数据另适用 [Unicode-3.0](https://docs.rs/crate/unicode-ident/1.0.27/source/LICENSE-UNICODE)。

### Unicode 数据

[分句分类表](crates/translations/src/tokenizer/categories.bin)由[生成工具](tools/tokenizer/categories.py)根据 Unicode 16.0.0 的 [DerivedGeneralCategory.txt](https://www.unicode.org/Public/16.0.0/ucd/extracted/DerivedGeneralCategory.txt) 合并类别并压缩生成。以下为 [Unicode 许可原文](https://www.unicode.org/license.txt)，[副本](crates/translations/src/tokenizer/UNICODE-LICENSE.txt)随分词模块提供。

```text
UNICODE LICENSE V3

COPYRIGHT AND PERMISSION NOTICE

Copyright © 1991-2026 Unicode, Inc.

NOTICE TO USER: Carefully read the following legal agreement. BY
DOWNLOADING, INSTALLING, COPYING OR OTHERWISE USING DATA FILES, AND/OR
SOFTWARE, YOU UNEQUIVOCALLY ACCEPT, AND AGREE TO BE BOUND BY, ALL OF THE
TERMS AND CONDITIONS OF THIS AGREEMENT. IF YOU DO NOT AGREE, DO NOT
DOWNLOAD, INSTALL, COPY, DISTRIBUTE OR USE THE DATA FILES OR SOFTWARE.

Permission is hereby granted, free of charge, to any person obtaining a
copy of data files and any associated documentation (the "Data Files") or
software and any associated documentation (the "Software") to deal in the
Data Files or Software without restriction, including without limitation
the rights to use, copy, modify, merge, publish, distribute, and/or sell
copies of the Data Files or Software, and to permit persons to whom the
Data Files or Software are furnished to do so, provided that either (a)
this copyright and permission notice appear with all copies of the Data
Files or Software, or (b) this copyright and permission notice appear in
associated Documentation.

THE DATA FILES AND SOFTWARE ARE PROVIDED "AS IS", WITHOUT WARRANTY OF ANY
KIND, EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF
MERCHANTABILITY, FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT OF
THIRD PARTY RIGHTS.

IN NO EVENT SHALL THE COPYRIGHT HOLDER OR HOLDERS INCLUDED IN THIS NOTICE
BE LIABLE FOR ANY CLAIM, OR ANY SPECIAL INDIRECT OR CONSEQUENTIAL DAMAGES,
OR ANY DAMAGES WHATSOEVER RESULTING FROM LOSS OF USE, DATA OR PROFITS,
WHETHER IN AN ACTION OF CONTRACT, NEGLIGENCE OR OTHER TORTIOUS ACTION,
ARISING OUT OF OR IN CONNECTION WITH THE USE OR PERFORMANCE OF THE DATA
FILES OR SOFTWARE.

Except as contained in this notice, the name of a copyright holder shall
not be used in advertising or otherwise to promote the sale, use or other
dealings in these Data Files or Software without prior written
authorization of the copyright holder.
```

### SIMD_Utils 与指数近似

[Rust 数学算子](crates/translations/src/ops/mod.rs)为复现 Marian ARM64 数值行为，在 Rust 中实现 Cephes 指数近似，并核对 [browsermt/simd_utils 的系数](https://github.com/browsermt/simd_utils/blob/d0793d86aea9036a5bc77b9ca7791dff024168ca/simd_utils_constants.h)和 [neon_mathfun.h](https://github.com/browsermt/simd_utils/blob/d0793d86aea9036a5bc77b9ca7791dff024168ca/neon_mathfun.h)。本项目实现已改为 Rust 运算，原作者未提供此版本。生产库不编译这些上游 C 头文件。

上游 [BSD-2-Clause](https://github.com/browsermt/simd_utils/blob/d0793d86aea9036a5bc77b9ca7791dff024168ca/LICENSE) 全文如下。

```text
BSD 2-Clause License

Copyright (c) 2019, JishinMaster
All rights reserved.

Redistribution and use in source and binary forms, with or without
modification, are permitted provided that the following conditions are met:

1. Redistributions of source code must retain the above copyright notice, this
   list of conditions and the following disclaimer.

2. Redistributions in binary form must reproduce the above copyright notice,
   this list of conditions and the following disclaimer in the documentation
   and/or other materials provided with the distribution.

THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS "AS IS"
AND ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT LIMITED TO, THE
IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR A PARTICULAR PURPOSE ARE
DISCLAIMED. IN NO EVENT SHALL THE COPYRIGHT HOLDER OR CONTRIBUTORS BE LIABLE
FOR ANY DIRECT, INDIRECT, INCIDENTAL, SPECIAL, EXEMPLARY, OR CONSEQUENTIAL
DAMAGES (INCLUDING, BUT NOT LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS OR
SERVICES; LOSS OF USE, DATA, OR PROFITS; OR BUSINESS INTERRUPTION) HOWEVER
CAUSED AND ON ANY THEORY OF LIABILITY, WHETHER IN CONTRACT, STRICT LIABILITY,
OR TORT (INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY OUT OF THE USE
OF THIS SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE.
```

`neon_mathfun.h` 另有以下 zlib 声明。

```text
/* NEON implementation of sin, cos, exp and log

   Inspired by Intel Approximate Math library, and based on the
   corresponding algorithms of the cephes math library
*/

/* Copyright (C) 2011  Julien Pommier

  This software is provided 'as-is', without any express or implied
  warranty.  In no event will the authors be held liable for any damages
  arising from the use of this software.

  Permission is granted to anyone to use this software for any purpose,
  including commercial applications, and to alter it and redistribute it
  freely, subject to the following restrictions:

  1. The origin of this software must not be misrepresented; you must not
     claim that you wrote the original software. If you use this software
     in a product, an acknowledgment in the product documentation would be
     appreciated but is not required.
  2. Altered source versions must be plainly marked as such, and must not be
     misrepresented as being the original software.
  3. This notice may not be removed or altered from any source distribution.

  (this is the zlib license)
*/
```

### memchr

```text
The MIT License (MIT)

Copyright (c) 2015 Andrew Gallant

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in
all copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN
THE SOFTWARE.
```

### zmij

作者 David Tolnay。以下为发行包的 `LICENSE-MIT` 全文。

```text
Permission is hereby granted, free of charge, to any
person obtaining a copy of this software and associated
documentation files (the "Software"), to deal in the
Software without restriction, including without
limitation the rights to use, copy, modify, merge,
publish, distribute, sublicense, and/or sell copies of
the Software, and to permit persons to whom the Software
is furnished to do so, subject to the following
conditions:

The above copyright notice and this permission notice
shall be included in all copies or substantial portions
of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF
ANY KIND, EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED
TO THE WARRANTIES OF MERCHANTABILITY, FITNESS FOR A
PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT
SHALL THE AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY
CLAIM, DAMAGES OR OTHER LIABILITY, WHETHER IN AN ACTION
OF CONTRACT, TORT OR OTHERWISE, ARISING FROM, OUT OF OR
IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER
DEALINGS IN THE SOFTWARE.
```

## 外置模型

[Mozilla Translations 的分发说明](https://github.com/mozilla/translations/blob/69c16b73f5e907466799d79e14b8df2241479c41/README.md)将模型文件按 [MPL-2.0](https://www.mozilla.org/MPL/2.0/) 提供。权重、词表和候选表均从 Mozilla 官方存储获取，不随 Rust 库分发。下表链接指向各版本的权重压缩包。同版本的其他文件名、解压大小与 SHA-256 见[固定清单](crates/translations/tests/fixtures/models.json)，发布记录可核对[官方注册表](https://storage.googleapis.com/moz-fx-translations-data--303e-prod-translations-data/db/models.json)。另外分发这些文件时，应保留适用的 MPL 声明，并按该许可证提供受覆盖源码和获取方式。

| 方向与渠道 | 版本和下载地址 |
|---|---|
| `es-en` Release | [`retrain_hr_HbNjJ60BTwmVTbhfFxuduA`](https://storage.googleapis.com/moz-fx-translations-data--303e-prod-translations-data/models/es-en/retrain_hr_HbNjJ60BTwmVTbhfFxuduA/exported/model.esen.intgemm.alphas.bin.gz) |
| `da-en` Release | [`spring-2024_U1vVpsWWT-K4L9pRfP1K1g`](https://storage.googleapis.com/moz-fx-translations-data--303e-prod-translations-data/models/da-en/spring-2024_U1vVpsWWT-K4L9pRfP1K1g/exported/model.daen.intgemm.alphas.bin.gz) |
| `en-zh` Release | [`llmaat_finetune10M_qe8_f2_ByQcSxGXQRqGi-UTxYE43g`](https://storage.googleapis.com/moz-fx-translations-data--303e-prod-translations-data/models/en-zh/llmaat_finetune10M_qe8_f2_ByQcSxGXQRqGi-UTxYE43g/exported/model.enzh.intgemm.alphas.bin.gz) |
| `zh-en` Release Android | [`cjk_retrain_base-memory_cNY_yaJCStGwnTeXgW8A5w`](https://storage.googleapis.com/moz-fx-translations-data--303e-prod-translations-data/models/zh-en/cjk_retrain_base-memory_cNY_yaJCStGwnTeXgW8A5w/exported/model.zhen.intgemm.alphas.bin.gz) |
| `zh-en` Release Desktop | [`cjk_icu_base_LQeOIbF7Sbq3XA8lsRPotw`](https://storage.googleapis.com/moz-fx-translations-data--303e-prod-translations-data/models/zh-en/cjk_icu_base_LQeOIbF7Sbq3XA8lsRPotw/exported/model.zhen.intgemm.alphas.bin.gz) |
| `tr-en` Release | [`statmt_xxxxxxxxRxSxxxxxxxxxxA`](https://storage.googleapis.com/moz-fx-translations-data--303e-prod-translations-data/models/tr-en/statmt_xxxxxxxxRxSxxxxxxxxxxA/exported/model.tren.intgemm.alphas.bin.gz) |

## 开发工具和上游补丁

[原生诊断驱动](tools/native/driver.mm)和[分词参考工具](tools/tokenizer/reference.cpp)仅供本地对照。Rust 库不链接原生驱动，不随附上游源码仓库、原生二进制或前缀数据。重新分发原生构建时，需针对实际打入的第三方源码及静态库另行核对声明。

- [Mozilla Translations 固定源码](https://github.com/mozilla/translations/tree/69c16b73f5e907466799d79e14b8df2241479c41)中 `inference/src/translator` 的原有内容和[采样补丁](patches/mozilla-translations-trace.patch)对这部分的修改适用 [MPL-2.0](https://github.com/mozilla/translations/blob/69c16b73f5e907466799d79e14b8df2241479c41/LICENSE)。本项目增加了请求、时间与译文采样点。可按[构建步骤](tools/native/driver.mm)从上述版本和补丁取得修改后的对应源码。下方保留 MPL Exhibit A 声明。
- [Marian Fork](https://github.com/mozilla/translations/blob/69c16b73f5e907466799d79e14b8df2241479c41/inference/marian-fork/LICENSE.md) 使用 MIT。采样补丁增加候选、图执行、网络层、搜索和量化计算对照。[macOS ARM64 兼容补丁](patches/mozilla-translations-macos-arm64.patch)修改 Marian 的 ARM 选项、Microsoft 异常工具的数组常量、zlib 的旧 Mac 平台判断以及 SentencePiece 的枚举处理。这些修改由本项目提供。
- [SentencePiece](https://github.com/browsermt/sentencepiece/blob/ae41b7740d7006596bb9257e83340b2620db9d00/LICENSE) 采用 Apache-2.0，涉及的训练器文件标注 `Copyright 2016 Google Inc.`。其[本地构建依赖](https://github.com/browsermt/sentencepiece/tree/ae41b7740d7006596bb9257e83340b2620db9d00/third_party)包括 absl（Apache-2.0）、darts_clone 和 protobuf-lite（BSD-3-Clause）、esaxx（MIT）。
- [Ruy](https://github.com/google/ruy/blob/2d950b3bfa7ebfbe7a97ecb44b1cc4da5ac1d6f0/LICENSE) 采用 Apache-2.0，`Copyright 2019 Google LLC.`。本地参考构建使用其 [cpuinfo](https://github.com/pytorch/cpuinfo/blob/5916273f79a21551890fd3d56fc5375a78d1598d/LICENSE) 子模块（BSD-2-Clause）。
- [ssplit-cpp](https://github.com/browsermt/ssplit-cpp/blob/a311f9865ade34db1e8e080e6cc146f55dafb067/LICENSE.md) 的代码采用 Apache-2.0，Copyright 2019 University of Edinburgh。未加载或分发其 LGPL-2.1 前缀数据。
- [算子探针](tools/operators/Cargo.toml)使用独立的[锁文件](tools/operators/Cargo.lock)，依赖 [RTen 0.28.0](https://github.com/robertknight/rten/tree/96147920a58fd84057826dfd358a227c06d4447b) 的 rten-base、rten-simd、rten-vecmath、rten-gemm、rten-tensor、rten-parallel（Copyright (c) 2026 RTen project contributors.），以及 rayon 1.12.0、rayon-core 1.13.0、crossbeam-deque 0.8.8、crossbeam-epoch 0.9.21、crossbeam-utils 0.8.23、either 1.19.0、smallvec 1.16.7 和 typeid 1.0.3。这些依赖均选用 Apache-2.0。
- [sentencepiece-rs 0.2.2](https://crates.io/crates/sentencepiece-rs/0.2.2)（Apache-2.0）只用于[分词选型实验](docs/tokenizer.md)，未将该包纳入生产或测试依赖。

### Mozilla Public License 2.0（Exhibit A）

```text
This Source Code Form is subject to the terms of the Mozilla Public
License, v. 2.0. If a copy of the MPL was not distributed with this
file, You can obtain one at http://mozilla.org/MPL/2.0/.
```

### Marian Fork

```text
MIT License

Copyright (c) 2016 Marcin Junczys-Dowmunt, the University of Edinburgh, Adam
Mickiewicz University

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in
all copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
```

### Microsoft Cognitive Toolkit

[ExceptionWithCallStack.cpp](https://github.com/mozilla/translations/blob/69c16b73f5e907466799d79e14b8df2241479c41/inference/marian-fork/src/3rd_party/ExceptionWithCallStack.cpp) 标注 `Copyright (c) Microsoft. All rights reserved.`，下方保留 [CNTK 许可](https://github.com/microsoft/CNTK/blob/master/LICENSE.md)。

```text
# Microsoft Cognitive Toolkit (CNTK)

Copyright (c) Microsoft Corporation.  All rights reserved.
MIT License

Permission is hereby granted, free of charge, to any person obtaining a copy of this software and associated documentation files (the "Software"), to deal in the Software without restriction, including without limitation the rights to use, copy, modify, merge, publish, distribute, sublicense, and/or sell copies of the Software, and to permit persons to whom the Software is furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY, FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM, OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE SOFTWARE.
```

### zlib 1.2.11

兼容补丁涉及的 [zutil.h](https://github.com/mozilla/translations/blob/69c16b73f5e907466799d79e14b8df2241479c41/inference/marian-fork/src/3rd_party/zlib/zutil.h) 标注 Copyright (C) 1995-2016 Jean-loup Gailly, Mark Adler，分发条件见同一版本的 [zlib.h](https://github.com/mozilla/translations/blob/69c16b73f5e907466799d79e14b8df2241479c41/inference/marian-fork/src/3rd_party/zlib/zlib.h)。

```text
/* zlib.h -- interface of the 'zlib' general purpose compression library
  version 1.2.11, January 15th, 2017

  Copyright (C) 1995-2017 Jean-loup Gailly and Mark Adler

  This software is provided 'as-is', without any express or implied
  warranty.  In no event will the authors be held liable for any damages
  arising from the use of this software.

  Permission is granted to anyone to use this software for any purpose,
  including commercial applications, and to alter it and redistribute it
  freely, subject to the following restrictions:

  1. The origin of this software must not be misrepresented; you must not
     claim that you wrote the original software. If you use this software
     in a product, an acknowledgment in the product documentation would be
     appreciated but is not required.
  2. Altered source versions must be plainly marked as such, and must not be
     misrepresented as being the original software.
  3. This notice may not be removed or altered from any source distribution.

  Jean-loup Gailly        Mark Adler
  jloup@gzip.org          madler@alumni.caltech.edu


  The data format used by the zlib library is described by RFCs (Request for
  Comments) 1950 to 1952 in the files http://tools.ietf.org/html/rfc1950
  (zlib format), rfc1951 (deflate format) and rfc1952 (gzip format).
*/
```

## Android 示例运行时

Android 的 AAR 由宿主提供 [Kotlin stdlib 2.2.21](https://github.com/JetBrains/kotlin/tree/v2.2.21) 和 [kotlinx-coroutines-core-jvm 1.10.2](https://github.com/Kotlin/kotlinx.coroutines/tree/1.10.2)，示例 APK 的 DEX 含运行库。两者由 JetBrains 及项目贡献者提供，均按 Apache License 2.0 分发，许可全文见随附的 LICENSE。示例未附带模型。
