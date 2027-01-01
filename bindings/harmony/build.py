"""Offline build of HarmonyOS ARM64 native libraries, HAR staging payload, and optional signed-HAP device verification."""
import argparse
from hashlib import sha256
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import time
import zipfile

SRC = Path(__file__).resolve().parent
ROOT = SRC.parents[1]
OUT = ROOT / "target/harmony"
HAR = OUT / "translations-har"
TARGET = "aarch64-unknown-linux-ohos"
OH_SDK = Path(os.getenv("DEVECO_SDK_HOME", "/Applications/DevEco-Studio.app/Contents/sdk"))
OH_NATIVE = OH_SDK / "default/openharmony/native"
OH_CC = OH_NATIVE / "llvm/bin/aarch64-unknown-linux-ohos-clang"
OH_READELF = OH_NATIVE / "llvm/bin/llvm-readelf"
HEADERS = ROOT / "crates/translations-ffi/include"
FFI = "libtranslations_ffi.so"
OHOS = "libtranslations_ohos.so"
BUNDLE = "dev.moonix.translationsprobe"
DEFAULT_PROFILE = ROOT / ".tmp/harmony-check/app/build-profile.json5"


def run(*args, **kwargs):
    subprocess.run(args, cwd=ROOT, check=True, **kwargs)


def hdc_call(hdc, hdc_key, *args, timeout=150):
    res = subprocess.run([hdc, "-t", hdc_key, *args], capture_output=True, text=True, timeout=timeout)
    if res.returncode or "[Fail]" in res.stdout + res.stderr:
        raise RuntimeError(f"hdc {' '.join(map(str, args))}: {(res.stderr + res.stdout)[:400]}")
    return res.stdout.strip()


def build_native():
    if not OH_CC.is_file():
        raise SystemExit(f"Missing OHOS clang at {OH_CC}. Set DEVECO_SDK_HOME.")
    flags = f"-C link-arg=-Wl,-soname,{FFI}"
    sysroot = ROOT / "target/mobile-sysroot"
    if (sysroot / "lib/rustlib" / TARGET).is_dir():
        flags = f"--sysroot {sysroot} " + flags
    run(
        "cargo", "build", "--locked", "--offline", "--release",
        "-p", "translations-ffi", "--target", TARGET,
        env=dict(
            os.environ,
            RUSTFLAGS=flags,
            CARGO_TARGET_AARCH64_UNKNOWN_LINUX_OHOS_LINKER=str(OH_CC),
        ),
    )
    rust_dir = ROOT / "target" / TARGET / "release"
    libs_dir = OUT / "libs/arm64-v8a"
    libs_dir.mkdir(parents=True, exist_ok=True)
    shutil.copy2(rust_dir / FFI, libs_dir / FFI)

    run(
        OH_CC,
        "-std=c11", "-O2", "-Wall", "-Wextra", "-Werror",
        "-shared", "-fPIC",
        f"-Wl,-soname,{OHOS}",
        "-Wl,--no-undefined",
        "-I", HEADERS,
        SRC / "src/main/cpp/napi_bridge.c",
        "-L", libs_dir,
        "-ltranslations_ffi", "-lace_napi.z", "-lqos", "-lpthread",
        "-o", libs_dir / OHOS,
    )

    for lib in (FFI, OHOS):
        path = libs_dir / lib
        elf = subprocess.check_output([OH_READELF, "-hdW", path], text=True)
        if "AArch64" not in elf or f"Library soname: [{lib}]" not in elf:
            raise ValueError(f"Bad OHOS AArch64 shared library: {lib}")
        if lib == OHOS:
            for dep in (FFI, "libace_napi.z.so", "libqos.so"):
                if f"Shared library: [{dep}]" not in elf:
                    raise ValueError(f"{OHOS} missing NEEDED dependency {dep}")
        print(sha256(path.read_bytes()).hexdigest()[:16], lib, path.stat().st_size, "bytes OK")
    return libs_dir


def stage_har(libs_dir):
    if HAR.exists():
        shutil.rmtree(HAR)
    for rel in (
        "oh-package.json5",
        "build-profile.json5",
        "hvigorfile.ts",
        "Index.ets",
        "src/main/module.json5",
        "src/main/ets/TranslationEngine.ets",
        "src/main/ets/ModelStore.ets",
        "src/main/cpp/CMakeLists.txt",
        "src/main/cpp/napi_bridge.c",
        "src/main/cpp/types/libtranslations_ohos/oh-package.json5",
        "src/main/cpp/types/libtranslations_ohos/Index.d.ts",
    ):
        dst = HAR / rel
        dst.parent.mkdir(parents=True, exist_ok=True)
        shutil.copy2(SRC / rel, dst)
    inc = HAR / "src/main/cpp/include"
    inc.mkdir(parents=True, exist_ok=True)
    for header in ("translations.h", "translations_engine.h"):
        shutil.copy2(HEADERS / header, inc / header)
    shutil.copytree(libs_dir, HAR / "libs/arm64-v8a")
    for notice in ("LICENSE", "THIRD_PARTY_NOTICES.md"):
        shutil.copy2(ROOT / notice, HAR / notice)
    print("Staged HarmonyOS HAR module at", HAR.relative_to(ROOT))


def _entry_ability_ets(count, interval_ms):
    return f"""import {{ UIAbility, Want }} from '@kit.AbilityKit';
import {{ window }} from '@kit.ArkUI';
import {{ systemDateTime }} from '@kit.BasicServicesKit';
import fs from '@ohos.file.fs';
import {{
  CancelToken,
  EngineError,
  EngineRow,
  Health,
  Installation,
  MemoryLevel,
  MemoryStats,
  Preload,
  QoSLevel,
  RowStatus,
  Storage,
  TranslationEngine,
  TranslationPlan,
  TrimResult,
}} from './TranslationEngine';
import {{ ModelStore }} from './ModelStore';

interface QosPassReport {{
  qos: string;
  count: number;
  intervalMs: number;
  p50Ms: number;
  p95Ms: number;
  maxMs: number;
  meanMs: number;
  over50Ms: number;
  latenciesMs: number[];
}}

interface VerifyReport {{
  ok: boolean;
  error: string;
  storage: string;
  coldPreloadMs: number;
  warmPreloadMs: number;
  coldStates: number[];
  warmStates: number[];
  sampleInput: string;
  sampleOutput: string;
  detailedStatuses: number[];
  detailedErrCode: number;
  queuedCancelMs: number;
  queuedCancelled: boolean;
  trimReleased: number;
  trimDeferred: number;
  residentAfterTrim: number;
  modelStoreOk: boolean;
  defaultQos: QosPassReport | null;
  userInteractiveQos: QosPassReport | null;
}}

const SAMPLES: string[] = [
  '明天见。后天好吗？',
  '今天的会议推迟到下午三点开始。',
  '请帮我把这份报告发给项目组的同事。',
  '如果网络不稳定，离线翻译仍然可以正常工作。',
];

function nowMs(): number {{
  return systemDateTime.getTime(true) / 1000000.0;
}}

function sleep(ms: number): Promise<void> {{
  return new Promise<void>((resolve: () => void) => {{
    setTimeout(resolve, ms);
  }});
}}

function readBytes(path: string): Uint8Array {{
  const stat = fs.statSync(path);
  const buf = new ArrayBuffer(stat.size);
  const file = fs.openSync(path, fs.OpenMode.READ_ONLY);
  try {{
    fs.readSync(file.fd, buf);
  }} finally {{
    fs.closeSync(file);
  }}
  return new Uint8Array(buf);
}}

function writeText(path: string, content: string): void {{
  const file = fs.openSync(
    path,
    fs.OpenMode.CREATE | fs.OpenMode.WRITE_ONLY | fs.OpenMode.TRUNC
  );
  try {{
    fs.writeSync(file.fd, content);
  }} finally {{
    fs.closeSync(file);
  }}
}}

async function runQosPass(
  catalog: Uint8Array,
  zhDir: string,
  jaDir: string,
  qosName: string,
  qosLevel: QoSLevel,
  count: number,
  intervalMs: number,
  statusPath: string
): Promise<QosPassReport> {{
  writeText(statusPath, `qos_${{qosName}}_open`);
  const engine = await TranslationEngine.open({{
    catalog: catalog,
    installed: [],
    profile: TranslationEngine.STANDARD,
    storage: Storage.MAPPED_IMMUTABLE,
    qosLevel: qosLevel,
  }});
  let plan: TranslationPlan | null = null;
  try {{
    writeText(statusPath, `qos_${{qosName}}_resolve`);
    let missing: Uint8Array[] = [];
    try {{
      const unexpected = await engine.resolve({{ source: 'zh-Hans', target: 'ja-Jpan-JP' }});
      unexpected.close();
      throw new Error('expected NeedsInstall');
    }} catch (e) {{
      if (e instanceof EngineError && e.code === 26 && e.missing.length === 2) {{
        missing = e.missing;
      }} else {{
        throw e as Error;
      }}
    }}
    const installs: Installation[] = [
      {{ content: missing[0], directory: zhDir, generation: 1 }},
      {{ content: missing[1], directory: jaDir, generation: 1 }},
    ];
    await engine.updateInventory(catalog, installs);
    plan = await engine.resolve({{ source: 'zh-Hans', target: 'ja-Jpan-JP' }});
    writeText(statusPath, `qos_${{qosName}}_preload`);
    await engine.preload(plan);

    // Warmup 3 sentences back-to-back, then stream with intervalMs gaps.
    const latencies: number[] = [];
    let over50 = 0;
    let sum = 0;
    const warmup = 3;
    for (let i = 0; i < warmup + count; i++) {{
      if (i >= warmup) {{
        writeText(statusPath, `qos_${{qosName}}_${{i - warmup + 1}}/${{count}}`);
      }}
      const text = SAMPLES[i % SAMPLES.length];
      const t0 = nowMs();
      const row: EngineRow = await engine.translateWithPlan(text, plan);
      const elapsed = nowMs() - t0;
      if (row.status !== RowStatus.COMPLETE || row.text.length === 0) {{
        throw new Error(`unexpected status ${{row.status}} at iter ${{i}}`);
      }}
      if (i === 0 && row.text !== 'また明日ね。翌日、いい?') {{
        throw new Error(`output mismatch: ${{row.text}}`);
      }}
      if (i >= warmup) {{
        const rounded = Math.round(elapsed * 100) / 100;
        latencies.push(rounded);
        sum += elapsed;
        if (elapsed > 50.0) over50++;
        await sleep(intervalMs);
      }}
    }}
    const sorted: number[] = latencies.slice().sort((a: number, b: number) => a - b);
    const p50 = sorted[Math.floor(sorted.length / 2)];
    const p95 = sorted[Math.floor(((sorted.length - 1) * 95) / 100)];
    const maxV = sorted[sorted.length - 1];
    return {{
      qos: qosName,
      count: count,
      intervalMs: intervalMs,
      p50Ms: p50,
      p95Ms: p95,
      maxMs: maxV,
      meanMs: Math.round((sum / count) * 100) / 100,
      over50Ms: over50,
      latenciesMs: latencies,
    }};
  }} finally {{
    writeText(statusPath, `qos_${{qosName}}_closing`);
    if (plan !== null) plan.close();
    await engine.closeAndWait();
  }}
}}

async function runVerification(root: string): Promise<void> {{
  const statusPath = root + '/status.txt';
  const reportPath = root + '/report.json';
  const report: VerifyReport = {{
    ok: false,
    error: '',
    storage: 'mappedImmutable',
    coldPreloadMs: 0,
    warmPreloadMs: 0,
    coldStates: [],
    warmStates: [],
    sampleInput: SAMPLES[0],
    sampleOutput: '',
    detailedStatuses: [],
    detailedErrCode: 0,
    queuedCancelMs: 0,
    queuedCancelled: false,
    trimReleased: 0,
    trimDeferred: 0,
    residentAfterTrim: -1,
    modelStoreOk: false,
    defaultQos: null,
    userInteractiveQos: null,
  }};
  try {{
    writeText(statusPath, 'running_functional');
    const catalog = readBytes(root + '/mobile.bin');
    const zhDir = root + '/zh-en';
    const jaDir = root + '/en-ja';

    // Smoke-test ModelStore on real HarmonyOS storage (staging -> commit -> markCorrupt -> reclaim).
    const msRoot = root + '/model-store-smoke';
    const ms = new ModelStore(msRoot, true);
    const dummyKey = new Uint8Array(32);
    dummyKey[0] = 0xab;
    dummyKey[31] = 0xcd;
    const stg = ms.stagingDirectory(dummyKey);
    writeText(stg + '/weights.bin', 'ok');
    const committed = ms.commit(dummyKey, stg);
    ms.markCorrupt([dummyKey]);
    const marked = ms.installations();
    ms.remove(dummyKey);
    const reclaimed = ms.reclaimUnused();
    report.modelStoreOk = committed.generation === 1 && marked.length === 1 &&
      marked[0].health === Health.CORRUPT && reclaimed >= 1;
    if (!report.modelStoreOk) {{
      throw new Error('ModelStore smoke check failed');
    }}

    const engine = await TranslationEngine.open({{
      catalog: catalog,
      installed: [],
      profile: TranslationEngine.STANDARD,
    }});
    let plan: TranslationPlan | null = null;
    try {{
      let missing: Uint8Array[] = [];
      try {{
        const p0 = await engine.resolve({{ source: 'zh-Hans', target: 'ja-Jpan-JP' }});
        p0.close();
        throw new Error('expected NeedsInstall');
      }} catch (e) {{
        if (e instanceof EngineError && e.code === 26 && e.missing.length === 2) {{
          missing = e.missing;
        }} else {{
          throw e as Error;
        }}
      }}
      const installs: Installation[] = [
        {{ content: missing[0], directory: zhDir, generation: 1 }},
        {{ content: missing[1], directory: jaDir, generation: 1 }},
      ];
      await engine.updateInventory(catalog, installs);
      plan = await engine.resolve({{ source: 'zh-Hans', target: 'ja-Jpan-JP' }});

      const tc0 = nowMs();
      const coldStates: Preload[] = await engine.preload(plan);
      report.coldPreloadMs = Math.round((nowMs() - tc0) * 100) / 100;
      report.coldStates = coldStates.map((s: Preload): number => s as number);

      const tw0 = nowMs();
      const warmStates: Preload[] = await engine.preload(plan);
      report.warmPreloadMs = Math.round((nowMs() - tw0) * 100) / 100;
      report.warmStates = warmStates.map((s: Preload): number => s as number);

      const row = await engine.translateWithPlan(SAMPLES[0], plan);
      report.sampleOutput = row.text;
      if (row.status !== RowStatus.COMPLETE || row.text !== 'また明日ね。翌日、いい?') {{
        throw new Error(`sample mismatch: status=${{row.status}} text=${{row.text}}`);
      }}

      const oversize = 'a'.repeat(1048577);
      const detailed: EngineRow[] = await engine.translateBatchDetailed([SAMPLES[0], oversize], plan);
      report.detailedStatuses = detailed.map((r: EngineRow): number => r.status as number);
      report.detailedErrCode = detailed[1].error ? detailed[1].error.code : 0;
      if (detailed[0].status !== RowStatus.COMPLETE || detailed[1].status !== RowStatus.FAILED ||
          report.detailedErrCode !== 7) {{
        throw new Error('detailed batch check failed');
      }}

      // Queued cancellation immediate permit release check
      const longText = SAMPLES[0].repeat(300);
      const blockerCancel = new CancelToken();
      const queuedCancel = new CancelToken();
      const blockerPromise = engine.translateWithPlan(longText, plan, blockerCancel);
      let waited = 0;
      while (waited < 200) {{
        const st: MemoryStats = await engine.memoryStats();
        if (st.inFlight >= 1) break;
        await sleep(5);
        waited++;
      }}
      const queuedPromise = engine.translateWithPlan('排队取消测试', plan, queuedCancel);
      await sleep(15);
      const tq0 = nowMs();
      queuedCancel.cancel();
      try {{
        await queuedPromise;
      }} catch (e) {{
        if (e instanceof EngineError && e.code === 9) {{
          report.queuedCancelled = true;
        }}
      }}
      report.queuedCancelMs = Math.round((nowMs() - tq0) * 100) / 100;
      blockerCancel.cancel();
      try {{
        await blockerPromise;
      }} catch (_e) {{
        // expected cancellation
      }}
      queuedCancel.close();
      blockerCancel.close();

      const trimmed: TrimResult = await engine.handleMemoryLevel(MemoryLevel.CRITICAL);
      report.trimReleased = trimmed.released;
      report.trimDeferred = trimmed.deferred;
      const afterTrim: MemoryStats = await engine.memoryStats();
      report.residentAfterTrim = afterTrim.resident;
      if (afterTrim.resident !== 0 || trimmed.deferred !== 0) {{
        throw new Error(`trim failed: resident=${{afterTrim.resident}} deferred=${{trimmed.deferred}}`);
      }}
    }} finally {{
      if (plan !== null) plan.close();
      await engine.closeAndWait();
    }}

    writeText(statusPath, 'running_qos_default');
    report.defaultQos = await runQosPass(
      catalog, zhDir, jaDir, 'QOS_DEFAULT', QoSLevel.DEFAULT, {count}, {interval_ms}, statusPath
    );
    writeText(reportPath, JSON.stringify(report, null, 2));

    writeText(statusPath, 'running_qos_user_interactive');
    report.userInteractiveQos = await runQosPass(
      catalog, zhDir, jaDir, 'QOS_USER_INTERACTIVE', QoSLevel.USER_INTERACTIVE, {count}, {interval_ms}, statusPath
    );

    report.ok = report.modelStoreOk && report.queuedCancelled && report.residentAfterTrim === 0;
    writeText(reportPath, JSON.stringify(report, null, 2));
    writeText(statusPath, report.ok ? 'done' : 'failed');
  }} catch (err) {{
    report.ok = false;
    report.error = String(err);
    writeText(reportPath, JSON.stringify(report, null, 2));
    writeText(statusPath, 'failed');
  }}
}}

export default class EntryAbility extends UIAbility {{
  private started = false;

  private maybeRun(): void {{
    const root = this.context.filesDir;
    const readyPath = root + '/ready';
    if (!fs.accessSync(readyPath)) {{
      writeText(root + '/status.txt', 'waiting');
      return;
    }}
    if (this.started) return;
    this.started = true;
    runVerification(root);
  }}

  onCreate(_want: Want): void {{
    this.maybeRun();
  }}

  onNewWant(_want: Want): void {{
    this.maybeRun();
  }}

  onWindowStageCreate(stage: window.WindowStage): void {{
    try {{
      stage.getMainWindowSync().setWindowKeepScreenOn(true);
    }} catch (_e) {{
      // best effort
    }}
    stage.loadContent('pages/Index');
  }}
}}
"""


def _build_verify_hap(base, libs_dir, count, interval_ms):
    def write(name, value):
        path = base / name
        path.parent.mkdir(parents=True, exist_ok=True)
        if not isinstance(value, str):
            value = json.dumps(value, indent=2)
        path.write_text(value + "\n")

    profile = Path(os.getenv("COMPAT_HARMONY_PROFILE", DEFAULT_PROFILE)).absolute()
    if not profile.is_file():
        raise SystemExit(
            f"Missing HarmonyOS debug signing profile at {profile}. "
            "Set COMPAT_HARMONY_PROFILE to a DevEco build-profile.json5."
        )
    settings = json.loads(profile.read_text())
    signing, = settings["app"]["signingConfigs"]
    if BUNDLE.encode() not in Path(signing["material"]["profile"]).read_bytes():
        raise ValueError(f"Expected a local debug profile for {BUNDLE}")

    base.mkdir(parents=True, exist_ok=True)
    (base / "build-profile.json5").symlink_to(profile)
    write("oh-package.json5", dict(modelVersion="6.0.0", name="translations-ohos-verify",
                                  version="1.0.0", dependencies={}))
    write("hvigor/hvigor-config.json5", dict(modelVersion="6.0.0", dependencies={},
                                             execution=dict(daemon=False, parallel=False)))
    for folder, kind in [("", "appTasks"), ("entry/", "hapTasks")]:
        write(folder + "hvigorfile.ts",
              f"import {{ {kind} }} from '@ohos/hvigor-ohos-plugin';\n"
              f"export default {{ system: {kind}, plugins: [] }};")
    write("entry/build-profile.json5", dict(apiType="stageMode", targets=[dict(name="default")]))

    types_rel = "src/main/cpp/types/libtranslations_ohos"
    write("entry/oh-package.json5", dict(
        name="entry", version="1.0.0",
        dependencies={"libtranslations_ohos.so": f"file:./{types_rel}"}
    ))
    types_dst = base / "entry" / types_rel
    types_dst.mkdir(parents=True, exist_ok=True)
    shutil.copy2(SRC / types_rel / "oh-package.json5", types_dst / "oh-package.json5")
    shutil.copy2(SRC / types_rel / "Index.d.ts", types_dst / "Index.d.ts")

    ets_dst = base / "entry/src/main/ets"
    ets_dst.mkdir(parents=True, exist_ok=True)
    shutil.copy2(SRC / "src/main/ets/TranslationEngine.ets", ets_dst / "TranslationEngine.ets")
    shutil.copy2(SRC / "src/main/ets/ModelStore.ets", ets_dst / "ModelStore.ets")
    write("entry/src/main/ets/EntryAbility.ets", _entry_ability_ets(count, interval_ms))
    write("entry/src/main/ets/pages/Index.ets", """@Entry
@Component
struct Index {
  build() {
    Column() {
      Text('TranslationEngine HarmonyOS 验收').fontSize(20)
    }.width('100%').height('100%').justifyContent(FlexAlign.Center)
  }
}""")

    app = dict(bundleName=BUNDLE, vendor="moonix", versionCode=1, versionName="1.0.0",
               label="$string:app_name", icon="$media:app_icon")
    write("AppScope/app.json5", dict(app=app))
    icon = base / "AppScope/resources/base/media/app_icon.png"
    icon.parent.mkdir(parents=True)
    template = OH_SDK.parent / "plugins/openharmony/lib/templates/project/New Project/code template"
    shutil.copyfile(template / "AppScope/res/media/app_icon.png", icon)
    write("AppScope/resources/base/element/string.json",
          dict(string=[dict(name="app_name", value="Translations Engine Verify")]))
    write("AppScope/resources/base/element/color.json",
          dict(color=[dict(name="background", value="#FFFFFF")]))
    ability = dict(name="EntryAbility", srcEntry="./ets/EntryAbility.ets", exported=True,
                   launchType="singleton", icon=app["icon"], label=app["label"],
                   startWindowIcon=app["icon"], startWindowBackground="$color:background")
    module = dict(name="entry", type="entry", mainElement="EntryAbility", deviceTypes=["phone"],
                  deliveryWithInstall=True, installationFree=False, pages="$profile:main_pages",
                  abilities=[ability])
    write("entry/src/main/module.json5", dict(module=module))
    write("entry/src/main/resources/base/profile/main_pages.json", dict(src=["pages/Index"]))

    hap_libs = base / "entry/libs/arm64-v8a"
    hap_libs.mkdir(parents=True, exist_ok=True)
    shutil.copy2(libs_dir / FFI, hap_libs / FFI)
    shutil.copy2(libs_dir / OHOS, hap_libs / OHOS)

    tools = OH_SDK.parent / "tools"
    java = OH_SDK.parent / "jbr/Contents/Home"
    paths = [tools / "node/bin", tools / "ohpm/bin", java / "bin", os.environ["PATH"]]
    env = dict(os.environ, DEVECO_SDK_HOME=str(OH_SDK), JAVA_HOME=str(java),
               PATH=os.pathsep.join(map(str, paths)))
    for cmd in (
        [tools / "ohpm/bin/ohpm", "install", "--all", "--registry", "http://127.0.0.1:9", "--retry_times", "0"],
        [tools / "hvigor/bin/hvigorw", "assembleHap", "-p", "buildMode=debug", "--no-daemon", "--no-parallel"],
    ):
        res = subprocess.run(cmd, cwd=base, env=env, capture_output=True, text=True, timeout=240)
        if res.returncode:
            # Show compiler/ArkTS diagnostics without leaking signing config.
            lines = [ln for ln in (res.stdout + "\n" + res.stderr).splitlines()
                     if "signingconfig" not in ln.lower() and "password" not in ln.lower() and "storefile" not in ln.lower()]
            raise RuntimeError(f"{cmd[0].name} failed ({res.returncode}):\n" + "\n".join(lines[-120:]))
    return base / "entry/build/default/outputs/default/entry-default-signed.hap"


def verify_device(hdc_key, libs_dir, catalog, zh_dir, ja_dir, count, interval_ms):
    hdc = shutil.which("hdc") or str(OH_SDK / "default/openharmony/toolchains/hdc")
    if not Path(hdc).is_file():
        raise SystemExit(f"Missing hdc binary at {hdc}")
    if not catalog.is_file():
        raise SystemExit(f"Missing catalog {catalog}; run tools/engine/check-host.sh first.")

    def installed():
        return BUNDLE in hdc_call(hdc, hdc_key, "shell", "bm dump -a").split()

    if installed():
        raise RuntimeError(f"Refusing to replace an existing {BUNDLE} installation")

    remote_base = "data/storage/el2/base/haps/entry/files"
    scratch = ROOT / ".tmp"
    scratch.mkdir(exist_ok=True)
    with tempfile.TemporaryDirectory(dir=scratch, prefix="ohos-sdk-verify-") as tmpdir:
        tmp = Path(tmpdir)
        hap = _build_verify_hap(tmp / "app", libs_dir, count, interval_ms)
        print("Signed HarmonyOS verification HAP built OK", flush=True)
        try:
            hdc_call(hdc, hdc_key, "install", str(hap))
            hdc_call(hdc, hdc_key, "shell", f"aa start -a EntryAbility -b {BUNDLE}")
            for _ in range(30):
                time.sleep(1)
                try:
                    st = hdc_call(hdc, hdc_key, "shell", "-b", BUNDLE, f"cat {remote_base}/status.txt")
                    if st == "waiting":
                        break
                except RuntimeError:
                    pass
            else:
                raise RuntimeError("Timed out waiting for EntryAbility initialization")

            hdc_call(hdc, hdc_key, "file", "send", "-b", BUNDLE, str(catalog), f"{remote_base}/mobile.bin")
            for local_dir, name in ((zh_dir, "zh-en"), (ja_dir, "en-ja")):
                hdc_call(hdc, hdc_key, "shell", "-b", BUNDLE, f"mkdir -p {remote_base}/{name}")
                for f in sorted(Path(local_dir).iterdir()):
                    if f.is_file():
                        hdc_call(hdc, hdc_key, "file", "send", "-b", BUNDLE, str(f), f"{remote_base}/{name}/{f.name}")

            ready = tmp / "ready"
            ready.write_text("ready\n")
            hdc_call(hdc, hdc_key, "file", "send", "-b", BUNDLE, str(ready), f"{remote_base}/ready")
            hdc_call(hdc, hdc_key, "shell", f"aa start -a EntryAbility -b {BUNDLE}")

            last = None
            last_change = time.monotonic()
            deadline = time.monotonic() + max(180, count * interval_ms * 3 / 1000 + 60)
            while time.monotonic() < deadline:
                st = hdc_call(hdc, hdc_key, "shell", "-b", BUNDLE, f"cat {remote_base}/status.txt")
                if st != last:
                    print("device status:", st, flush=True)
                    last = st
                    last_change = time.monotonic()
                if st in ("done", "failed"):
                    break
                if time.monotonic() - last_change > 45:
                    raise TimeoutError(f"Stalled for 45s at status={last!r}")
                time.sleep(1)
            else:
                raise TimeoutError(f"Timed out waiting for HarmonyOS verification (last={last!r})")

            report_local = OUT / "device-verify-report.json"
            hdc_call(hdc, hdc_key, "file", "recv", "-b", BUNDLE, f"{remote_base}/report.json", str(report_local))
            print(report_local.read_text(), flush=True)
            if last != "done":
                raise SystemExit(1)
        finally:
            if installed():
                hdc_call(hdc, hdc_key, "uninstall", BUNDLE)
                print("Uninstalled temporary HarmonyOS verification app", flush=True)


def stage_demo(demo_dir):
    """Stage a standalone signing-free DevEco Studio HarmonyOS two-tab demo project."""
    if demo_dir.exists():
        shutil.rmtree(demo_dir)
    demo_dir.mkdir(parents=True, exist_ok=True)

    def write(name, value):
        path = demo_dir / name
        path.parent.mkdir(parents=True, exist_ok=True)
        if not isinstance(value, str):
            value = json.dumps(value, indent=2)
        path.write_text(value + "\n")

    write("build-profile.json5", dict(
        app=dict(
            signingConfigs=[],
            products=[dict(
                name="default",
                compatibleSdkVersion="5.0.0(12)",
                runtimeOS="HarmonyOS",
                buildOption=dict(strictMode=dict(
                    caseSensitiveCheck=True,
                    useNormalizedOHMUrl=True,
                )),
            )],
            buildModeSet=[
                dict(name="debug", buildOption=dict(debuggable=True)),
                dict(name="release", buildOption=dict(debuggable=False)),
            ],
        ),
        modules=[
            dict(name="entry", srcPath="./entry",
                 targets=[dict(name="default", applyToProducts=["default"])]),
            dict(name="translations_engine", srcPath="./translations-har"),
        ],
    ))
    write("oh-package.json5", dict(
        modelVersion="5.0.0",
        name="translations-harmony-demo",
        version="0.1.0",
        description="Two-tab offline Mozilla Translations example app for HarmonyOS / OpenHarmony",
        dependencies={},
    ))
    write("hvigor/hvigor-config.json5", dict(modelVersion="5.0.0", dependencies={}))
    for folder, kind in [("", "appTasks"), ("entry/", "hapTasks")]:
        write(folder + "hvigorfile.ts",
              f"import {{ {kind} }} from '@ohos/hvigor-ohos-plugin';\n"
              f"export default {{ system: {kind}, plugins: [] }};")
    write("entry/build-profile.json5", dict(apiType="stageMode", targets=[dict(name="default")]))

    shutil.copytree(HAR, demo_dir / "translations-har")
    shutil.copytree(SRC / "example/entry/src", demo_dir / "entry/src")
    write("entry/oh-package.json5", dict(
        name="entry", version="0.1.0",
        dependencies={"@translations/engine": "file:../translations-har"},
    ))

    rawfile = demo_dir / "entry/src/main/resources/rawfile"
    rawfile.mkdir(parents=True, exist_ok=True)
    run("python3", ROOT / "tools/engine/catalog.py", rawfile / "mobile.bin",
        "--profile", "test-mobile", "--downloads-json", rawfile / "downloads.json", "--overwrite")

    app = dict(bundleName="org.translationsrust.demo", vendor="translations-rust",
               versionCode=1, versionName="0.1.0",
               label="$string:app_name", icon="$media:app_icon")
    write("AppScope/app.json5", dict(app=app))
    icon = demo_dir / "AppScope/resources/base/media/app_icon.png"
    icon.parent.mkdir(parents=True)
    template = OH_SDK.parent / "plugins/openharmony/lib/templates/project/New Project/code template"
    shutil.copyfile(template / "AppScope/res/media/app_icon.png", icon)
    write("AppScope/resources/base/element/string.json",
          dict(string=[dict(name="app_name", value="Offline Translate")]))
    write("AppScope/resources/base/element/color.json",
          dict(color=[dict(name="background", value="#FFFFFF")]))
    write("README.md", (
        "# Offline Translate — HarmonyOS Demo\n\n"
        "Standalone two-tab HarmonyOS / OpenHarmony ArkUI demo (Translate + Offline Model Downloads) "
        "bundling the prebuilt `@translations/engine` ARM64 HAR (`translations-har/`) and "
        "`mobile.bin` / `downloads.json` rawfiles.\n\n"
        "## Run in DevEco Studio\n\n"
        "1. Open this directory in DevEco Studio.\n"
        "2. Open **File -> Project Structure -> Signing Configs** and click **Automatically generate signature**.\n"
        "3. Connect a HarmonyOS ARM64 device and click **Run**.\n"
    ))
    for notice in ("LICENSE", "THIRD_PARTY_NOTICES.md"):
        shutil.copy2(ROOT / notice, demo_dir / notice)
    print("Staged standalone HarmonyOS demo project at", demo_dir)


def check_example(libs_dir, out_hap=None):
    """Build the two-tab HarmonyOS example app via hvigorw to verify strict ArkTS compilation."""
    profile = Path(os.getenv("COMPAT_HARMONY_PROFILE", DEFAULT_PROFILE)).absolute()
    if not profile.is_file():
        raise SystemExit(
            f"Missing HarmonyOS debug signing profile at {profile}. "
            "Set COMPAT_HARMONY_PROFILE to a DevEco build-profile.json5."
        )
    scratch = ROOT / ".tmp"
    scratch.mkdir(exist_ok=True)
    with tempfile.TemporaryDirectory(dir=scratch, prefix="ohos-example-build-") as tmpdir:
        base = Path(tmpdir) / "app"
        base.mkdir(parents=True, exist_ok=True)

        def write(name, value):
            path = base / name
            path.parent.mkdir(parents=True, exist_ok=True)
            if not isinstance(value, str):
                value = json.dumps(value, indent=2)
            path.write_text(value + "\n")

        profile_data = json.loads(profile.read_text())
        modules = list(profile_data.get("modules", []))
        modules.append(dict(name="translations_engine", srcPath="./translations-har"))
        profile_data["modules"] = modules
        write("build-profile.json5", profile_data)
        write("oh-package.json5", dict(modelVersion="6.0.0", name="translations-example-app",
                                      version="0.1.0", dependencies={}))
        write("hvigor/hvigor-config.json5", dict(modelVersion="6.0.0", dependencies={},
                                                 execution=dict(daemon=False, parallel=False)))
        for folder, kind in [("", "appTasks"), ("entry/", "hapTasks")]:
            write(folder + "hvigorfile.ts",
                  f"import {{ {kind} }} from '@ohos/hvigor-ohos-plugin';\n"
                  f"export default {{ system: {kind}, plugins: [] }};")
        write("entry/build-profile.json5", dict(apiType="stageMode", targets=[dict(name="default")]))

        # Bundle HAR as a local module dependency and copy the example entry module verbatim.
        shutil.copytree(HAR, base / "translations-har")
        shutil.copytree(SRC / "example/entry/src", base / "entry/src")
        write("entry/oh-package.json5", dict(
            name="entry", version="0.1.0",
            dependencies={"@translations/engine": "file:../translations-har"}
        ))

        rawfile = base / "entry/src/main/resources/rawfile"
        rawfile.mkdir(parents=True, exist_ok=True)
        run("python3", ROOT / "tools/engine/catalog.py", rawfile / "mobile.bin",
            "--profile", "test-mobile", "--downloads-json", rawfile / "downloads.json", "--overwrite")

        app = dict(bundleName=BUNDLE, vendor="translations-rust", versionCode=1, versionName="0.1.0",
                   label="$string:app_name", icon="$media:app_icon")
        write("AppScope/app.json5", dict(app=app))
        icon = base / "AppScope/resources/base/media/app_icon.png"
        icon.parent.mkdir(parents=True)
        template = OH_SDK.parent / "plugins/openharmony/lib/templates/project/New Project/code template"
        shutil.copyfile(template / "AppScope/res/media/app_icon.png", icon)
        write("AppScope/resources/base/element/string.json",
              dict(string=[dict(name="app_name", value="Offline Translate")]))
        write("AppScope/resources/base/element/color.json",
              dict(color=[dict(name="background", value="#FFFFFF")]))

        tools = OH_SDK.parent / "tools"
        java = OH_SDK.parent / "jbr/Contents/Home"
        paths = [tools / "node/bin", tools / "ohpm/bin", java / "bin", os.environ["PATH"]]
        env = dict(os.environ, DEVECO_SDK_HOME=str(OH_SDK), JAVA_HOME=str(java),
                   PATH=os.pathsep.join(map(str, paths)))
        for cmd in (
            [tools / "ohpm/bin/ohpm", "install", "--all", "--registry", "http://127.0.0.1:9", "--retry_times", "0"],
            [tools / "hvigor/bin/hvigorw", "assembleHap", "-p", "buildMode=debug", "--no-daemon", "--no-parallel"],
        ):
            res = subprocess.run(cmd, cwd=base, env=env, capture_output=True, text=True, timeout=240)
            if res.returncode:
                lines = [ln for ln in (res.stdout + "\n" + res.stderr).splitlines()
                         if "signingconfig" not in ln.lower() and "password" not in ln.lower() and "storefile" not in ln.lower()]
                raise RuntimeError(f"{cmd[0].name} failed ({res.returncode}):\n" + "\n".join(lines[-120:]))
        hap = base / "entry/build/default/outputs/default/entry-default-signed.hap"
        with zipfile.ZipFile(hap) as zf:
            names = set(zf.namelist())
        for expected in (
            "libs/arm64-v8a/libtranslations_ffi.so",
            "libs/arm64-v8a/libtranslations_ohos.so",
            "resources/rawfile/mobile.bin",
            "resources/rawfile/downloads.json",
        ):
            if expected not in names:
                raise RuntimeError(f"Built HAP missing expected entry: {expected}")
        if out_hap is not None:
            out_hap.parent.mkdir(parents=True, exist_ok=True)
            shutil.copy2(hap, out_hap)
        print("HarmonyOS two-tab example HAP compiled OK:", hap.stat().st_size, "bytes")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--verify-device", metavar="HDC_KEY",
                        help="Build a signed debug HAP embedding the official ArkTS/N-API SDK and run QoS A/B verification")
    parser.add_argument("--check-example", action="store_true",
                        help="Compile the two-tab HarmonyOS example app with hvigorw")
    parser.add_argument("--example-hap", type=Path, default=None,
                        help="Optional output path to copy the compiled two-tab example HAP")
    parser.add_argument("--stage-demo", type=Path, default=None,
                        help="Stage a standalone signing-free DevEco Studio demo project directory")
    parser.add_argument("--catalog", type=Path, default=ROOT / "target/engine-swift/mobile.bin")
    parser.add_argument("--zh-dir", type=Path,
                        default=ROOT / "references/compat/models/zh-en--cjk_retrain_base-memory_cNY_yaJCStGwnTeXgW8A5w")
    parser.add_argument("--ja-dir", type=Path,
                        default=ROOT / "references/compat/models/en-ja--llmaat_finetune10M_qe8_f2_ApiGGQIwTKuF9i_k3n9Q2Q")
    parser.add_argument("--count", type=int, default=30)
    parser.add_argument("--interval-ms", type=int, default=500)
    args = parser.parse_args()
    libs_dir = build_native()
    stage_har(libs_dir)
    if args.stage_demo:
        stage_demo(args.stage_demo)
    if args.check_example or args.example_hap:
        check_example(libs_dir, args.example_hap)
    if args.verify_device:
        verify_device(args.verify_device, libs_dir, args.catalog, args.zh_dir, args.ja_dir,
                      args.count, args.interval_ms)
