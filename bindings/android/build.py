"""Offline macOS build of an ARM64 AAR and unsigned sample. Never installs an APK."""
import argparse
from hashlib import sha256
import os
from pathlib import Path
import subprocess
import tempfile
from zipfile import ZipFile, ZipInfo, ZIP_STORED, ZIP_DEFLATED

SRC = Path(__file__).resolve().parent
ROOT = SRC.parents[1]
OUT = ROOT / "target/android"
SDK = Path(os.getenv("ANDROID_HOME", Path.home() / "Library/Android/sdk"))
NDK = Path(os.getenv("ANDROID_NDK_HOME", SDK / "ndk/28.2.13676358"))
LLVM = NDK / "toolchains/llvm/prebuilt/darwin-x86_64/bin"
BUILD = SDK / "build-tools/36.0.0"
ANDROID = SDK / "platforms/android-36/android.jar"
TARGET = "aarch64-linux-android"
JNI = "libtranslations_jni.so"
FFI = "libtranslations_ffi.so"
HEADERS = ROOT / "crates/translations-ffi/include"
CFLAGS = ["-std=c11", "-O2", "-Wall", "-Wextra", "-Werror", "-I", HEADERS]
AAR = "translations.aar"
APK = "sample-unsigned.apk"


def run(*args, **kwargs):
    subprocess.run(args, cwd=ROOT, check=True, **kwargs)


def kotlin_toolchain():
    if "GRADLE_HOME" in os.environ:
        lib = Path(os.environ["GRADLE_HOME"]) / "lib"
        return lib, [lib / "kotlin-stdlib-2.2.21.jar", lib / "kotlinx-coroutines-core-jvm-1.10.2.jar"], None
    gradle = Path(os.getenv("GRADLE_USER_HOME", Path.home() / ".gradle"))
    for lib in sorted(gradle.glob("wrapper/dists/gradle-9.3.1-*/*/gradle-9.3.1/lib")):
        if (lib / "kotlin-compiler-embeddable-2.2.21.jar").is_file():
            return lib, [lib / "kotlin-stdlib-2.2.21.jar", lib / "kotlinx-coroutines-core-jvm-1.10.2.jar"], None
    studio = Path("/Applications/Android Studio.app/Contents/plugins/Kotlin/kotlinc")
    if (studio / "bin/kotlinc").is_file() and (studio / "lib/kotlinx-coroutines-core-jvm.jar").is_file():
        lib = studio / "lib"
        return lib, [lib / "kotlin-stdlib.jar", lib / "kotlinx-coroutines-core-jvm.jar"], studio / "bin/kotlinc"
    raise SystemExit("Set GRADLE_HOME to Gradle 9.3.1 or install Android Studio Kotlin plugin.")


def compile_kt(sources, output, *deps):
    cp = os.pathsep.join(map(str, [*RUNTIME, *deps]))
    src_list = list(sources) if isinstance(sources, (list, tuple)) else [sources]
    if KOTLINC is not None:
        run(KOTLINC, "-jvm-target", "1.8", "-no-stdlib", "-no-reflect", "-classpath", cp, *src_list, "-d", output)
    else:
        run("java", "--enable-native-access=ALL-UNNAMED", "-cp", LIB / "*",
            "org.jetbrains.kotlin.cli.jvm.K2JVMCompiler", "-jvm-target", "1.8", "-no-stdlib",
            "-no-reflect", "-classpath", cp, *src_list, "-d", output)


def native(work):
    flags = "-C link-arg=-Wl,-z,max-page-size=16384 -C link-arg=-Wl,-soname," + FFI
    sysroot = ROOT / "target/mobile-sysroot"
    if (sysroot / "lib/rustlib" / TARGET).exists():
        flags = f"--sysroot {sysroot} " + flags
    linker = LLVM / "aarch64-linux-android24-clang"
    run("cargo", "build", "--locked", "--offline", "--release", "-p", "translations-ffi",
        "--target", TARGET,
        env=dict(os.environ, RUSTFLAGS=flags, CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER=str(linker)))
    rust = ROOT / "target" / TARGET / "release"
    run(linker, *CFLAGS, "-shared", "-fPIC", "-Wl,-z,max-page-size=16384,-soname," + JNI,
        "-Wl,--no-undefined", SRC / "bridge.c", "-L", rust, "-ltranslations_ffi", "-o", work / JNI)
    for lib, path in ((JNI, work / JNI), (FFI, rust / FFI)):
        elf = subprocess.check_output([LLVM / "llvm-readelf", "-hldW", path], text=True)
        loads = [s.split() for s in elf.splitlines() if s.lstrip().startswith("LOAD ")]
        if "AArch64" not in elf or not loads or f"Library soname: [{lib}]" not in elf:
            raise ValueError(f"Bad ARM64 shared library: {lib}")
        if lib == JNI and f"Shared library: [{FFI}]" not in elf:
            raise ValueError("JNI missing Rust dependency")
        for row in loads:
            if int(row[-1], 16) < 16384 or (int(row[1], 16) - int(row[2], 16)) % 16384:
                raise ValueError(f"Bad 16 KiB LOAD alignment in {lib}: {row}")
        print(lib, len(loads), "LOAD segments aligned for 16 KiB")
    return {JNI: (work / JNI).read_bytes(), FFI: (rust / FFI).read_bytes()}


def put(archive, name, content, stored=False):
    info = ZipInfo(name)
    info.compress_type = ZIP_STORED if stored else ZIP_DEFLATED
    archive.writestr(info, content)


def align(work, name, prefix, libs):
    src = work / ("unaligned-" + name)
    dst = work / name
    run(BUILD / "zipalign", "-P", "16", "4", src, dst)
    run(BUILD / "zipalign", "-c", "-P", "16", "4", dst)
    with ZipFile(dst) as z:
        if z.testzip() is not None:
            raise ValueError("bad ZIP entry")
        actual = {path for path in z.namelist() if path.endswith(".so")}
        expected = {prefix + "/arm64-v8a/" + lib for lib in libs}
        if actual != expected:
            raise ValueError("wrong native payload")
        for path in actual:
            if z.getinfo(path).compress_type != ZIP_STORED or z.read(path) != libs[Path(path).name]:
                raise ValueError(f"bad stored library: {path}")
    print(name, "uncompressed ARM64 payload, ZIP alignment OK")


def package(work):
    libs = native(work)
    compile_kt([SRC / "Translations.kt", SRC / "ModelStore.kt"], work / "classes.jar")
    with ZipFile(work / ("unaligned-" + AAR), "w") as aar:
        for name in ("AndroidManifest.xml", "proguard.txt"):
            put(aar, name, (SRC / name).read_bytes())
        put(aar, "classes.jar", (work / "classes.jar").read_bytes())
        put(aar, "R.txt", b"")
        for name in ("LICENSE", "THIRD_PARTY_NOTICES.md"):
            put(aar, "META-INF/" + name, (ROOT / name).read_bytes())
        for lib, content in libs.items():
            put(aar, "jni/arm64-v8a/" + lib, content, True)
    align(work, AAR, "jni", libs)

    # Consume the actual AAR payload for the sample, with dependencies supplied by the host.
    with ZipFile(work / AAR) as aar:
        aar_manifest = aar.read("AndroidManifest.xml").decode("utf-8")
        if "android.permission.INTERNET" in aar_manifest:
            raise ValueError("library AAR must not declare INTERNET permission")
        classes = work / "aar-classes.jar"
        classes.write_bytes(aar.read("classes.jar"))
        compile_kt(SRC / "sample/MainActivity.kt", work / "sample.jar", classes, ANDROID)
        run(BUILD / "aapt2", "link", "--manifest", SRC / "sample/AndroidManifest.xml",
            "-I", ANDROID, "-o", work / "resources.apk")
        run(BUILD / "d8", "--release", "--min-api", "24", "--lib", ANDROID, "--output",
            work / "dex.zip", work / "sample.jar", classes, *RUNTIME)
        run("python3", ROOT / "tools/engine/catalog.py", work / "mobile.bin",
            "--profile", "test-mobile", "--downloads-json", work / "downloads.json", "--overwrite")
        with ZipFile(work / ("unaligned-" + APK), "w") as apk:
            with ZipFile(work / "resources.apk") as res:
                for name in res.namelist():
                    put(apk, name, res.read(name), name == "resources.arsc")
            with ZipFile(work / "dex.zip") as dex:
                if "classes.dex" not in dex.namelist():
                    raise ValueError("missing classes.dex")
                for name in dex.namelist():
                    put(apk, name, dex.read(name))
            put(apk, "assets/mobile.bin", (work / "mobile.bin").read_bytes())
            put(apk, "assets/downloads.json", (work / "downloads.json").read_bytes())
            for lib in libs:
                put(apk, "lib/arm64-v8a/" + lib, aar.read("jni/arm64-v8a/" + lib), True)
            for name in ("LICENSE", "THIRD_PARTY_NOTICES.md"):
                put(apk, "assets/licenses/" + name, aar.read("META-INF/" + name))
    align(work, APK, "lib", libs)
    manifest = subprocess.check_output([BUILD / "aapt2", "dump", "badging", work / APK], text=True)
    if "launchable-activity: name='org.translationsrust.sample.MainActivity'" not in manifest:
        raise ValueError("missing sample activity")
    return classes


def host_test(work, classes):
    run("cargo", "build", "--locked", "--offline", "--release", "-p", "translations-ffi")
    # Android Studio JBR omits host jni.h. NDK jni.h defines the VM-neutral JNI 1.6 table.
    run("cc", *CFLAGS, "-dynamiclib", "-idirafter", LLVM.parent / "sysroot/usr/include",
        SRC / "tests/host.c", "-L", ROOT / "target/release", "-ltranslations_ffi",
        "-o", work / "libtranslations_jni.dylib")
    tests = work / "tests.jar"
    compile_kt(SRC / "tests/Host.kt", tests, classes)
    run("java", "--enable-native-access=ALL-UNNAMED", "-Xcheck:jni", f"-Djava.library.path={work}",
        "-cp", os.pathsep.join(map(str, [classes, tests, *RUNTIME])), "HostKt")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--host-test", action="store_true", help="exercise AAR classes with macOS JNI")
    args = parser.parse_args()
    LIB, RUNTIME, KOTLINC = kotlin_toolchain()
    OUT.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=OUT) as tmp:
        work = Path(tmp)
        classes = package(work)
        if args.host_test:
            host_test(work, classes)
        for name in (AAR, APK):
            dst = OUT / name
            (work / name).replace(dst)
            print(sha256(dst.read_bytes()).hexdigest(), dst.relative_to(ROOT), dst.stat().st_size)
