import CTranslations
import Foundation

public struct TranslationError: LocalizedError, Sendable {
    public enum Code: Int32, Sendable {
        case invalid = 1
        case io, missing, ambiguous, corrupt, unsupported
        case resourceLimit, outputLimit, cancelled, busy, panic
    }

    public let code: Code
    /// Zero-based row when the error belongs to a specific batch item.
    public let inputIndex: Int?

    fileprivate init(_ code: Code, index: Int? = nil) {
        self.code = code
        self.inputIndex = index
    }

    public var errorDescription: String? {
        let reason = String(cString: tr_error_message(code.rawValue))
        return inputIndex.map { "input[\($0)] \(reason)" } ?? reason
    }
}

private func checked(_ status: Int32, index: Int? = nil) throws {
    guard status != TR_OK else { return }
    guard status != TR_CANCELLED else { throw CancellationError() }
    throw TranslationError(.init(rawValue: status) ?? .panic, index: index)
}

private func handle(_ create: (inout OpaquePointer?) -> Int32) throws -> OpaquePointer {
    var value: OpaquePointer?
    try checked(create(&value))
    guard let value else { throw TranslationError(.panic) }
    return value
}

extension Data {
    func withView<T>(_ body: (TrBytes) throws -> T) rethrows -> T {
        try withUnsafeBytes { (buf: UnsafeRawBufferPointer) in
            try body(TrBytes(data: buf.bindMemory(to: UInt8.self).baseAddress, len: buf.count))
        }
    }
}

final class CancellableState<T>: @unchecked Sendable {
    let lock = NSLock()
    var started = false
    var finished = false
    var continuation: CheckedContinuation<T, any Error>?
    var operation: Operation?
}

private final class BlockingQueue: @unchecked Sendable {
    let queue = OperationQueue()

    init(_ name: String, maxConcurrent: Int) {
        queue.name = name
        queue.maxConcurrentOperationCount = maxConcurrent
        queue.qualityOfService = .userInitiated
    }

    func run<T: Sendable>(_ body: @escaping @Sendable () throws -> T) async throws -> T {
        try Task.checkCancellation()
        return try await withCheckedThrowingContinuation { continuation in
            queue.addOperation {
                continuation.resume(with: Result(catching: body))
            }
        }
    }

    func runCancellable<T: Sendable>(
        _ token: Request,
        _ body: @escaping @Sendable (Request) throws -> T
    ) async throws -> T {
        try Task.checkCancellation()
        let state = CancellableState<T>()
        return try await withTaskCancellationHandler {
            try await withCheckedThrowingContinuation { continuation in
                let op = BlockOperation()
                op.addExecutionBlock {
                    let shouldRun = state.lock.withLock { () -> Bool in
                        if state.finished { return false }
                        state.started = true
                        return true
                    }
                    guard shouldRun else { return }
                    let result = Result {
                        guard !token.isCancelled else { throw CancellationError() }
                        return try body(token)
                    }
                    let cont = state.lock.withLock { () -> CheckedContinuation<T, any Error>? in
                        if state.finished { return nil }
                        state.finished = true
                        let c = state.continuation
                        state.continuation = nil
                        state.operation = nil
                        return c
                    }
                    cont?.resume(with: result)
                }
                let cancelled = state.lock.withLock { () -> Bool in
                    if token.isCancelled {
                        state.finished = true
                        return true
                    }
                    state.continuation = continuation
                    state.operation = op
                    return false
                }
                if cancelled {
                    continuation.resume(throwing: CancellationError())
                } else {
                    queue.addOperation(op)
                }
            }
        } onCancel: {
            token.cancel()
            let pending = state.lock.withLock { () -> (CheckedContinuation<T, any Error>?, Operation?) in
                if state.started || state.finished { return (nil, nil) }
                state.finished = true
                let c = state.continuation
                state.continuation = nil
                let op = state.operation
                state.operation = nil
                return (c, op)
            }
            pending.1?.cancel()
            pending.0?.resume(throwing: CancellationError())
        }
    }
}

private let legacyLoadQueue = BlockingQueue("translations.legacy.load", maxConcurrent: 2)

/// Rust shares the immutable model between independent sessions. Native calls
/// retain the Swift owner for their duration, including across detached tasks.
public final class Model: @unchecked Sendable {
    public enum Vocabulary: Sendable {
        case shared(Data)
        case separate(source: Data, target: Data)
    }

    fileprivate let raw: OpaquePointer

    private init(_ create: (inout OpaquePointer?) -> Int32) throws {
        guard tr_abi_version() == 1 else { throw TranslationError(.unsupported) }
        raw = try handle(create)
    }

    deinit { tr_model_free(raw) }

    /// Open a single directory of decompressed model files on a worker thread.
    public static func load(from directory: URL) async throws -> Model {
        guard directory.isFileURL else { throw TranslationError(.invalid) }
        try Task.checkCancellation()
        let model = try await legacyLoadQueue.run {
            try Model { out in
                Data(directory.path.utf8).withView { tr_model_load($0, &out) }
            }
        }
        try Task.checkCancellation()
        return model
    }

    /// The native loader copies all borrowed buffers before this call returns.
    public static func load(weights: Data, shortlist: Data, vocabulary: Vocabulary) async throws -> Model {
        try Task.checkCancellation()
        let model = try await legacyLoadQueue.run {
            let source: Data
            let target: Data
            switch vocabulary {
            case .shared(let data):
                (source, target) = (data, Data())
            case .separate(let src, let tgt):
                guard !tgt.isEmpty else { throw TranslationError(.invalid) }
                (source, target) = (src, tgt)
            }
            return try Model { out in
                weights.withView { w in
                    shortlist.withView { lex in
                        source.withView { src in
                            target.withView { tgt in
                                tr_model_load_from_memory(w, lex, src, tgt, &out)
                            }
                        }
                    }
                }
            }
        }
        try Task.checkCancellation()
        return model
    }

    public func translator() async throws -> Translator {
        try Task.checkCancellation()
        let translator = try await legacyLoadQueue.run { try Translator(self) }
        try Task.checkCancellation()
        return translator
    }
}

// Only the current request and its cancellation handler share this Rust atomic.
// ARC releases it after both the call and a concurrent signal have finished.
final class Request: @unchecked Sendable {
    let raw: OpaquePointer
    init() throws { raw = try handle { tr_cancel_create(&$0) } }
    private let lock = NSLock()
    private var stopped = false
    var isCancelled: Bool { lock.withLock { stopped } }
    func cancel() {
        lock.withLock { stopped = true }
        tr_cancel(raw)
    }
    deinit { tr_cancel_free(raw) }
}

private final class Session: @unchecked Sendable {
    let raw: OpaquePointer
    init(_ model: Model) throws {
        raw = try withExtendedLifetime(model) {
            try handle { tr_session_create(model.raw, &$0) }
        }
    }
    deinit { tr_session_free(raw) }
}

/// A serial, reusable session. Use another session on the same model for parallel work.
public actor Translator {
    private let session: Session
    private let queue = BlockingQueue("translations.legacy.session", maxConcurrent: 1)

    fileprivate init(_ model: Model) throws {
        session = try Session(model)
    }

    public static func load(from directory: URL) async throws -> Translator {
        try await Model.load(from: directory).translator()
    }

    public func translate(_ text: String) async throws -> String {
        let result = try await run([text], grouped: false)
        return result[0]
    }

    public func translateBatch(_ texts: [String]) async throws -> [String] {
        try await run(texts, grouped: true)
    }

    private func run(_ texts: [String], grouped: Bool) async throws -> [String] {
        try Task.checkCancellation()
        let token = try Request()
        let session = self.session
        let result = try await queue.runCancellable(token) { req in
            try session.perform(texts, grouped: grouped, token: req)
        }
        try Task.checkCancellation()
        return result
    }

}

extension Session {
    // No suspension while the session or any memory view is borrowed by C.
    fileprivate func perform(_ texts: [String], grouped: Bool, token: Request) throws -> [String] {
        guard texts.count <= 4096 else { throw TranslationError(.resourceLimit) }
        var storage = [UInt8]()
        var offsets = [0]
        for (i, text) in texts.enumerated() {
            guard text.utf8.count <= (1 << 20) - storage.count else {
                throw TranslationError(.resourceLimit, index: grouped ? i : nil)
            }
            storage.append(contentsOf: text.utf8)
            offsets.append(storage.count)
        }

        var result: OpaquePointer?
        var failed = -1
        let status = storage.withUnsafeBufferPointer { buf in
            let views = texts.indices.map { i in
                TrBytes(data: buf.baseAddress?.advanced(by: offsets[i]), len: offsets[i + 1] - offsets[i])
            }
            if !grouped {
                return tr_translate(raw, views[0], token.raw, &result)
            }
            return views.withUnsafeBufferPointer {
                tr_translate_batch(raw, $0.baseAddress, $0.count, token.raw, &result, &failed)
            }
        }
        try checked(status, index: failed < 0 ? nil : failed)
        guard let result else { throw TranslationError(.panic) }
        defer { tr_result_free(result) }
        guard tr_result_count(result) == texts.count else { throw TranslationError(.panic) }
        return try texts.indices.map { i in
            var view = TrBytes()
            try checked(tr_result_get(result, i, &view))
            if view.len == 0 { return "" }
            guard let data = view.data else { throw TranslationError(.panic) }
            return String(decoding: UnsafeBufferPointer(start: data, count: view.len), as: UTF8.self)
        }
    }
}
