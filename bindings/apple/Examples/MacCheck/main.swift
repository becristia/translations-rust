import Foundation
import Translations

enum CheckError: Error {
    case missingModelRoot
    case mismatch(String)
    case expectedFailure
}

func check(_ actual: String, _ expected: String) throws {
    guard actual.utf8.elementsEqual(expected.utf8) else { throw CheckError.mismatch(expected) }
}

func loadBytes(_ dir: URL, _ id: String, split: Bool) async throws -> Translator {
    let files = try await Task.detached {
        func read(_ name: String) throws -> Data {
            try Data(contentsOf: dir.appendingPathComponent(name))
        }
        let vocab: Model.Vocabulary =
            split
            ? .separate(source: try read("srcvocab.\(id).spm"), target: try read("trgvocab.\(id).spm"))
            : .shared(try read("vocab.\(id).spm"))
        return try (read("model.\(id).intgemm.alphas.bin"), read("lex.50.50.\(id).s2t.bin"), vocab)
    }.value
    // All Data and the original model can be dropped before translation.
    let model = try await Model.load(weights: files.0, shortlist: files.1, vocabulary: files.2)
    return try await model.translator()
}

func testSession(_ root: URL) async throws {
    let es = root.appendingPathComponent("es-en")
    let model = try await Model.load(from: es)
    let first = try await model.translator()
    let second = try await model.translator()
    let a = "Hola, mundo."
    let b = "Esta es una prueba de traducción."
    try check(try await first.translate(a), "Hi, world.")
    async let left = first.translate(b)
    async let right = second.translate(a)
    let (x, y) = try await (left, right)
    try check(x, "This is a translation test.")
    try check(y, "Hi, world.")
    try check(try await first.translate(a), "Hi, world.")
    try check(try await first.translate("Hola 😊\0 mundo."), "Hello 😊 spitting world.")
    try check(try await first.translate("__source__ hola __target__"), "snattling it snattling")
    let group = try await first.translateBatch(["", a, b])
    guard group == ["", "Hi, world.", "This is a translation test."],
        try await first.translateBatch([]).isEmpty
    else { throw CheckError.mismatch("batch") }

    do {
        _ = try await first.translateBatch(["", "__source__ __target__ __target__"])
        throw CheckError.expectedFailure
    } catch let e as TranslationError where e.code == .outputLimit && e.inputIndex == 1 {}
    do {
        _ = try await first.translateBatch([a, String(repeating: "x", count: 1 << 20)])
        throw CheckError.expectedFailure
    } catch let e as TranslationError where e.code == .resourceLimit && e.inputIndex == 1 {}
    do {
        _ = try await Translator.load(from: root.appendingPathComponent("missing-test-model"))
        throw CheckError.expectedFailure
    } catch let e as TranslationError where e.code == .io {}
    try check(try await first.translate(a), "Hi, world.")

    let long = String(repeating: "la ", count: 8 * 127)
    let pending = Task.detached { try await first.translate(long) }
    try await Task.sleep(for: .milliseconds(10))
    pending.cancel()
    do {
        _ = try await pending.value
        throw CheckError.expectedFailure
    } catch is CancellationError {}
    try check(try await first.translate(a), "Hi, world.")
    print("es-en path, repeat, parallel sessions, UTF-8 + NUL, batches, errors, cancellation and retry OK")

    let split = try await loadBytes(root.appendingPathComponent("en-zh"), "enzh", split: true)
    try check(try await split.translate("Hello, world."), "你好,世界。")
    try check(try await first.translate(a), "Hi, world.")
    print("en-zh separate vocabularies and original session OK")
}

guard CommandLine.arguments.count == 2 else { throw CheckError.missingModelRoot }
let root = URL(fileURLWithPath: CommandLine.arguments[1], isDirectory: true)
try await testSession(root)
for (name, expected) in [("zh-en-android", "Hello, the world."), ("zh-en-desktop", "Hello, world.")] {
    let translator = try await Translator.load(from: root.appendingPathComponent(name))
    try check(try await translator.translate("你好，世界。"), expected)
    print("\(name) path OK")
}
for _ in 0..<3 {
    let translator = try await loadBytes(root.appendingPathComponent("es-en"), "esen", split: false)
    try check(try await translator.translate("Hola, mundo."), "Hi, world.")
}
print("es-en shared vocabulary, repeated model and session destruction OK")
