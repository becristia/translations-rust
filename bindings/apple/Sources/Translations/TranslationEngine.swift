import CTranslations
import Foundation

public struct EngineError: Error, Sendable {
    public let code: Int32
    public enum Stage: UInt32, Sendable { case resolve, acquire, load, tokenize, decode, compose }
    public let stage: Stage?
    public let hop: UInt32
    public let stop: UInt32?
    public let width: Int?
    public let input: Int?
    public let segment: Int?
    public let content: Data?
    public let missing: [Data]
    public let repair: [Data]

    /// Referenced model content, falling back to the plan leg when only a hop is reported.
    public func content(in plan: TranslationPlan) -> Data? {
        if let content { return content }
        guard hop > 0, Int(hop) <= plan.legs.count else { return nil }
        return plan.legs[Int(hop) - 1].content
    }

    fileprivate init(_ code: Int32, _ fault: TrFault? = nil, missing: [Data] = [], repair: [Data] = []) {
        self.code = code
        self.stage = fault.flatMap { $0.code == TR_OK ? nil : Stage(rawValue: $0.stage) }
        self.hop = fault?.hop ?? 0
        self.stop = fault.flatMap { $0.stop == 0 ? nil : $0.stop }
        self.width = fault.flatMap { $0.width == 0 ? nil : $0.width }
        self.input = fault.flatMap { $0.input == -1 ? nil : $0.input }
        self.segment = fault.flatMap { $0.segment == -1 ? nil : $0.segment }
        let key = fault.flatMap { f -> Data? in
            let data = withUnsafeBytes(of: f.content) { Data($0) }
            return data.contains(where: { $0 != 0 }) ? data : nil
        }
        self.content = key ?? (code == TR_INTEGRITY ? repair.first : nil)
        self.missing = missing
        if code == TR_INTEGRITY, let key {
            self.repair = [key] + repair.filter { $0 != key }
        } else {
            self.repair = repair
        }
    }
}

private func engineChecked(_ code: Int32, _ fault: TrFault? = nil) throws {
    if code == TR_CANCELLED { throw CancellationError() }
    if code != TR_OK { throw EngineError(code, fault) }
}

private func copyBytes(_ bytes: TrBytes) -> Data {
    guard bytes.len > 0, let p = bytes.data else { return Data() }
    return Data(bytes: p, count: bytes.len)
}

private func keys(_ p: UnsafePointer<UInt8>?, _ count: Int) -> [Data] {
    guard let p else { return [] }
    return (0..<count).map { Data(bytes: p.advanced(by: $0 * 32), count: 32) }
}

// Keep the contiguous backing store alive across the entire synchronous call.
private func withBuffers<T>(_ values: [Data], _ body: ([TrBytes]) throws -> T) rethrows -> T {
    var storage = Data()
    let starts = values.map { value in
        let offset = storage.count
        storage.append(value)
        return offset
    }
    return try storage.withUnsafeBytes { (raw: UnsafeRawBufferPointer) in
        let base = raw.bindMemory(to: UInt8.self).baseAddress
        return try body(values.indices.map {
            TrBytes(data: base?.advanced(by: starts[$0]), len: values[$0].count)
        })
    }
}

public final class TranslationPlan: @unchecked Sendable {
    public enum Route: UInt32, Sendable { case identity, direct, pivot }
    public struct Leg: Sendable {
        public let source: String
        public let target: String
        public let architecture: UInt32
        public let channel: UInt32
        public let version: String
        public let content: Data
        public let tier: TranslationEngine.Tier
        public let generation: UInt64
        public let adjustments: UInt32
        public var key: TranslationEngine.ModelKey {
            .init(source: source, target: target, version: version, content: content)
        }

        fileprivate init(_ v: TrLeg) {
            source = String(decoding: copyBytes(v.key.source), as: UTF8.self)
            target = String(decoding: copyBytes(v.key.target), as: UTF8.self)
            architecture = v.architecture
            channel = v.channel
            version = String(decoding: copyBytes(v.key.version), as: UTF8.self)
            content = copyBytes(v.key.content)
            tier = TranslationEngine.Tier(rawValue: v.tier) ?? .auto
            generation = v.generation
            adjustments = v.adjustments
        }
    }

    public let route: Route
    public let mode: TranslationEngine.Mode
    public let format: TranslationEngine.Format
    public let legs: [Leg]
    public let repair: [Data]
    fileprivate let raw: OpaquePointer
    fileprivate init(_ p: OpaquePointer, _ view: TrPlanView) throws {
        guard let route = Route(rawValue: view.route),
              let mode = TranslationEngine.Mode(rawValue: view.mode),
              let format = TranslationEngine.Format(rawValue: view.format) else {
            throw EngineError(Int32(TR_PANIC))
        }
        self.route = route
        self.mode = mode
        self.format = format
        self.legs = [view.first, view.second].prefix(Int(view.route)).map(Leg.init)
        self.repair = keys(view.repair, view.repair_count)
        self.raw = p
    }
    deinit { tr_plan_free(raw) }
}

public struct EngineRow: Sendable {
    public enum Status: UInt32, Sendable { case complete, partial, failed }
    public let status: Status
    public let text: String
    public let error: EngineError?
    public let firstStops: Data
    public let secondStops: Data
    public let skipped: [Int]
    public let rewrapped: Int
    public let plan: TranslationPlan

    fileprivate init(_ row: TrRow, plan: TranslationPlan) {
        self.plan = plan
        status = Status(rawValue: row.status) ?? .failed
        text = String(decoding: copyBytes(row.text), as: UTF8.self)
        error = row.fault.code == TR_OK ? nil : EngineError(row.fault.code, row.fault)
        firstStops = copyBytes(row.first_stops)
        secondStops = copyBytes(row.second_stops)
        rewrapped = row.rewrapped
        skipped = Array(UnsafeBufferPointer(start: row.skipped, count: row.skipped_count))
    }
}

// Capacity includes queued work. OperationQueue bounds active jobs independently.
// Never block the caller or a Swift cooperative worker waiting for a permit.
private final class EngineExecutor: @unchecked Sendable {
    private let queue = OperationQueue()
    private let lock = NSLock()
    private var available: Int

    init(_ name: String, capacity: Int, parallelism: Int) {
        available = capacity
        queue.name = "translations.engine." + name
        queue.maxConcurrentOperationCount = parallelism
        queue.qualityOfService = .userInitiated
    }

    func run<T: Sendable>(_ body: @escaping @Sendable (Request) throws -> T) async throws -> T {
        try Task.checkCancellation()
        let request = try Request()
        try lock.withLock {
            guard available > 0 else { throw EngineError(Int32(TR_BUSY)) }
            available -= 1
        }
        let state = CancellableState<T>()
        return try await withTaskCancellationHandler {
            try await withCheckedThrowingContinuation { continuation in
                let op = BlockOperation()
                op.addExecutionBlock { [self] in
                    let shouldRun = state.lock.withLock { () -> Bool in
                        if state.finished { return false }
                        state.started = true
                        return true
                    }
                    guard shouldRun else { return }
                    let result = Result {
                        guard !request.isCancelled else { throw CancellationError() }
                        return try body(request)
                    }
                    let cont = state.lock.withLock { () -> CheckedContinuation<T, any Error>? in
                        if state.finished { return nil }
                        state.finished = true
                        let c = state.continuation
                        state.continuation = nil
                        state.operation = nil
                        return c
                    }
                    if let cont {
                        lock.withLock { available += 1 }
                        cont.resume(with: result)
                    }
                }
                let cancelledBeforeEnqueue = state.lock.withLock { () -> Bool in
                    if request.isCancelled {
                        state.finished = true
                        return true
                    }
                    state.continuation = continuation
                    state.operation = op
                    return false
                }
                if cancelledBeforeEnqueue {
                    lock.withLock { available += 1 }
                    continuation.resume(throwing: CancellationError())
                } else {
                    queue.addOperation(op)
                }
            }
        } onCancel: {
            request.cancel()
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
            if let cont = pending.0 {
                lock.withLock { available += 1 }
                cont.resume(throwing: CancellationError())
            }
        }
    }
}

/// Apple host entry (macOS and iOS). Synchronous construction, resolve and updateInventory
/// remain available for background callers. UI clients should use the async entry points.
public final class TranslationEngine: @unchecked Sendable {
    public enum Storage: UInt32, Sendable {
        case owned = 1
        /// Keep every installation immutable and accessible until all readers exit.
        case mappedImmutable = 2
    }
    public enum Tier: UInt32, Sendable { case auto, fast, balanced, quality }
    public enum MatchPolicy: UInt32, Sendable { case prefer, strict }
    public enum Mode: UInt32, Sendable { case guarded, mozilla }
    public enum Format: UInt32, Sendable { case automatic, natural, faithful }
    public enum Preload: UInt32, Sendable { case resident, loaded, skipped }
    public struct Installation: Sendable {
        public let content: Data
        public let directory: URL
        public let generation: UInt64
        public let health: Health

        public init(content: Data, directory: URL, generation: UInt64, health: Health = .verified) {
            self.content = content
            self.directory = directory
            self.generation = generation
            self.health = health
        }
    }

    public struct ModelKey: Sendable, Equatable {
        public let source: String
        public let target: String
        public let version: String
        public let content: Data

        public init(source: String, target: String, version: String, content: Data) {
            self.source = source
            self.target = target
            self.version = version
            self.content = content
        }
        fileprivate func withKey<T>(_ body: (TrModelKey) throws -> T) throws -> T {
            guard !source.isEmpty, !target.isEmpty, !version.isEmpty, content.count == 32 else {
                throw EngineError(Int32(TR_INVALID))
            }
            return try withBuffers([Data(source.utf8), Data(target.utf8), Data(version.utf8), content]) {
                try body(TrModelKey(source: $0[0], target: $0[1], version: $0[2], content: $0[3]))
            }
        }
    }

    public struct Estimate: Sendable {
        public let content: Data
        public let resident, loading, session, mappedAllowance: UInt64
        public init(content: Data, resident: UInt64, loading: UInt64, session: UInt64,
                    mappedAllowance: UInt64 = 0) {
            self.content = content
            self.resident = resident
            self.loading = loading
            self.session = session
            self.mappedAllowance = mappedAllowance
        }
    }

    public struct Budget: Sendable {
        public let limit: UInt64
        public let estimates: [Estimate]
        public let autoEstimate: Bool
        public init(limit: UInt64, estimates: [Estimate] = [], autoEstimate: Bool = false) {
            self.limit = limit
            self.estimates = estimates
            self.autoEstimate = autoEstimate
        }
    }

    public enum Release: UInt32, Sendable { case notResident, released, deferred }
    public enum Health: UInt32, Sendable { case missing, verified, corrupt }
    public enum MemoryPressure: Sendable { case warning, critical }

    public struct MobileProfile: Sendable, Equatable {
        public let storage: Storage
        public let budgetLimit: UInt64
        public let idleCacheBytes: UInt64
        public let capacity: Int
        public let parallelism: Int
        public let maxTasks: Int

        public init(storage: Storage, budgetLimit: UInt64, idleCacheBytes: UInt64,
                    capacity: Int, parallelism: Int, maxTasks: Int) {
            self.storage = storage
            self.budgetLimit = budgetLimit
            self.idleCacheBytes = idleCacheBytes
            self.capacity = capacity
            self.parallelism = parallelism
            self.maxTasks = maxTasks
        }

        /// <= 4 GB RAM or constrained wearables: evict immediately when idle.
        public static let lowMemory = MobileProfile(
            storage: .owned,
            budgetLimit: 160 << 20,
            idleCacheBytes: 0,
            capacity: 2,
            parallelism: 1,
            maxTasks: 2
        )

        /// 6-8 GB mainstream mobile devices. Keep `.owned` on iOS until physical-device
        /// lock/background SIGBUS sign-off completes; pass `storage: .mappedImmutable` to opt in.
        public static let standard = MobileProfile(
            storage: .owned,
            budgetLimit: 256 << 20,
            idleCacheBytes: 96 << 20,
            capacity: 4,
            parallelism: 1,
            maxTasks: 4
        )

        /// >= 12 GB flagship devices and macOS: dual concurrency with mapped weights.
        public static let highMemory = MobileProfile(
            storage: .mappedImmutable,
            budgetLimit: 384 << 20,
            idleCacheBytes: 192 << 20,
            capacity: 6,
            parallelism: 2,
            maxTasks: 6
        )
    }
    public struct ModelState: Sendable {
        public let model: TranslationPlan.Leg
        public let health: Health
        public let resident: Bool
    }
    public struct LanguageState: Sendable {
        public let source, target: String
        public let route: TranslationPlan.Route
        public let installed, resident: Bool
    }
    public struct Inventory: Sendable {
        public let models: [ModelState]
        public let languages: [LanguageState]
    }
    public struct MemoryStats: Sendable {
        public let resident, inFlight, loading, loads, hits, generation: UInt64
        public let modelEstimate, mappedBytes, mappedAllowance, idleSessions, requests, reserved, results: UInt64
    }

    private let raw: OpaquePointer
    private let worker: EngineExecutor
    private let control: EngineExecutor
    private let closer: OperationQueue
    private let policyLock = NSLock()
    private var configuredIdleCacheBytes: UInt64?

    private static let opener = EngineExecutor("open", capacity: 16, parallelism: 2)

    private static func makeCloser() -> OperationQueue {
        let queue = OperationQueue()
        queue.name = "translations.engine.close"
        queue.maxConcurrentOperationCount = 1
        queue.qualityOfService = .userInitiated
        return queue
    }

    private static func inventory<T>(_ catalog: Data, _ installed: [Installation],
                                     _ body: (TrBytes, [TrInstall]) throws -> T) throws -> T {
        guard installed.count <= 16384, installed.allSatisfy({ $0.content.count == 32 && $0.directory.isFileURL }) else {
            throw EngineError(Int32(TR_INVALID))
        }
        let data = installed.flatMap { [$0.content, Data($0.directory.path.utf8)] }
        return try withBuffers(data) { views in
            let local = installed.indices.map { i in
                TrInstall(content: views[2*i], directory: views[2*i+1],
                          generation: installed[i].generation, health: installed[i].health.rawValue)
            }
            return try catalog.withView { try body($0, local) }
        }
    }

    public init(catalog: Data, installed: [Installation], storage: Storage, capacity: Int) throws {
        guard capacity > 0 else { throw EngineError(Int32(TR_INVALID)) }
        worker = EngineExecutor("inference", capacity: capacity, parallelism: 1)
        control = EngineExecutor("control", capacity: capacity, parallelism: 1)
        closer = Self.makeCloser()
        raw = try Self.create(catalog, installed, storage, nil)
    }

    public init(catalog: Data, installed: [Installation], storage: Storage, capacity: Int,
                parallelism: Int, budget: Budget? = nil) throws {
        guard parallelism > 0, parallelism <= capacity else { throw EngineError(Int32(TR_INVALID)) }
        worker = EngineExecutor("inference", capacity: capacity, parallelism: parallelism)
        control = EngineExecutor("control", capacity: capacity, parallelism: 1)
        closer = Self.makeCloser()
        raw = try Self.create(catalog, installed, storage, budget)
    }

    private static func create(_ catalog: Data, _ installed: [Installation], _ storage: Storage,
                               _ budget: Budget?) throws -> OpaquePointer {
        let estimates = budget?.estimates ?? []
        guard estimates.count <= 16384, estimates.allSatisfy({ $0.content.count == 32 }) else {
            throw EngineError(Int32(TR_INVALID))
        }
        return try inventory(catalog, installed) { bytes, local in
            try withBuffers(estimates.map(\.content)) { ids in
                let costs = estimates.enumerated().map { i, v in
                    TrEstimate(content: ids[i], resident: v.resident, loading: v.loading,
                               session: v.session, mapped_allowance: v.mappedAllowance)
                }
                return try costs.withUnsafeBufferPointer { buffer in
                    var config = TrEngineConfig()
                    config.storage = storage.rawValue
                    config.budget_enabled = budget == nil ? 0 : (budget!.autoEstimate ? 2 : 1)
                    config.limit = budget?.limit ?? 0
                    config.estimates = buffer.baseAddress
                    config.count = buffer.count
                    var p: OpaquePointer?
                    try engineChecked(tr_engine_create(config, bytes, local, local.count, &p))
                    guard let p else { throw EngineError(Int32(TR_PANIC)) }
                    return p
                }
            }
        }
    }

    public static func open(catalog: Data, installed: [Installation], storage: Storage, capacity: Int,
                            parallelism: Int = 1, budget: Budget? = nil) async throws -> TranslationEngine {
        try await opener.run { request in
            let engine = try TranslationEngine(catalog: catalog, installed: installed, storage: storage,
                                               capacity: capacity, parallelism: parallelism, budget: budget)
            if request.isCancelled {
                engine.close()
                throw CancellationError()
            }
            return engine
        }
    }

    public static func open(catalog: Data, installed: [Installation], profile: MobileProfile,
                            storage: Storage? = nil, estimates: [Estimate] = []) async throws -> TranslationEngine {
        let engine = try await open(
            catalog: catalog,
            installed: installed,
            storage: storage ?? profile.storage,
            capacity: profile.capacity,
            parallelism: profile.parallelism,
            budget: Budget(limit: profile.budgetLimit, estimates: estimates, autoEstimate: true)
        )
        do {
            try await engine.setIdleCacheBytes(profile.idleCacheBytes)
            try await engine.setMaxTasks(profile.maxTasks)
            return engine
        } catch {
            engine.close()
            throw error
        }
    }

    deinit {
        _ = tr_engine_close(raw)
        tr_engine_free(raw)
    }
    public func close() { _ = tr_engine_close(raw) }

    public func closeAndWait() async throws {
        close()
        try Task.checkCancellation()
        try await withCheckedThrowingContinuation { (continuation: CheckedContinuation<Void, any Error>) in
            closer.addOperation { [self] in
                let result = Result { try engineChecked(tr_engine_close_and_wait(raw)) }
                continuation.resume(with: result)
            }
        }
    }

    public func updateInventoryAsync(_ catalog: Data, installed: [Installation]) async throws {
        try await control.run { [self] _ in try updateInventory(catalog, installed: installed) }
    }

    public func updateInventory(_ catalog: Data, installed: [Installation]) throws {
        try Self.inventory(catalog, installed) { bytes, local in
            try engineChecked(tr_engine_update_inventory(raw, bytes, local, local.count))
        }
    }

    public func resolve(source: String, target: String, tier: Tier = .auto,
                        policy: MatchPolicy = .prefer, allowPivot: Bool = true,
                        mode: Mode = .guarded, format: Format = .automatic,
                        first: ModelKey? = nil, second: ModelKey? = nil) throws -> TranslationPlan {
        try resolveNow(source, target, tier, policy, allowPivot, mode, format, first, second)
    }

    public func resolveAsync(source: String, target: String, tier: Tier = .auto,
                             policy: MatchPolicy = .prefer, allowPivot: Bool = true,
                             mode: Mode = .guarded, format: Format = .automatic,
                             first: ModelKey? = nil, second: ModelKey? = nil) async throws -> TranslationPlan {
        try await control.run { [self] _ in
            try resolveNow(source, target, tier, policy, allowPivot, mode, format, first, second)
        }
    }

    private func resolveNow(_ source: String, _ target: String, _ tier: Tier, _ policy: MatchPolicy,
                            _ allowPivot: Bool, _ mode: Mode, _ format: Format,
                            _ first: ModelKey?, _ second: ModelKey?) throws -> TranslationPlan {
        func withLock<T>(_ key: ModelKey?, _ body: (TrModelKey) throws -> T) throws -> T {
            if let key { return try key.withKey(body) }
            return try body(TrModelKey())
        }
        return try withBuffers([Data(source.utf8), Data(target.utf8)]) { tags in
            var opt = TrOptions()
            opt.source = tags[0]
            opt.target = tags[1]
            opt.tier = tier.rawValue
            opt.strict = policy.rawValue
            opt.disable_pivot = allowPivot ? 0 : 1
            opt.mode = mode.rawValue
            opt.format = format.rawValue
            var p: OpaquePointer?
            var fault = TrFault()
            let status = try withLock(first) { a in
                try withLock(second) { b in
                    opt.first = a
                    opt.second = b
                    return tr_engine_resolve_v2(raw, &opt, &p, &fault)
                }
            }
            guard let p else { throw EngineError(status, fault) }
            do {
                var view = TrPlanView()
                try engineChecked(tr_plan_view(p, &view))
                if status == TR_NEEDS_INSTALL || status == TR_INTEGRITY {
                    throw EngineError(status, fault, missing: keys(view.missing, view.missing_count),
                                      repair: keys(view.repair, view.repair_count))
                }
                try engineChecked(status, fault)
                return try TranslationPlan(p, view)
            } catch {
                tr_plan_free(p)
                throw error
            }
        }
    }

    public func listInventory() async throws -> Inventory {
        try await control.run { [self] _ in
            var handle: OpaquePointer?
            try engineChecked(tr_engine_list(raw, &handle))
            guard let handle else { throw EngineError(Int32(TR_PANIC)) }
            defer { tr_catalog_list_free(handle) }
            var v = TrCatalogView()
            try engineChecked(tr_catalog_view(handle, &v))
            let models = try UnsafeBufferPointer(start: v.models, count: v.model_count).map { row in
                guard let health = Health(rawValue: row.health) else { throw EngineError(Int32(TR_PANIC)) }
                return ModelState(model: TranslationPlan.Leg(row.model), health: health, resident: row.resident != 0)
            }
            let languages = try UnsafeBufferPointer(start: v.languages, count: v.language_count).map { row in
                guard let route = TranslationPlan.Route(rawValue: row.route) else { throw EngineError(Int32(TR_PANIC)) }
                return LanguageState(source: String(decoding: copyBytes(row.source), as: UTF8.self),
                                     target: String(decoding: copyBytes(row.target), as: UTF8.self),
                                     route: route, installed: row.installed != 0, resident: row.resident != 0)
            }
            return Inventory(models: models, languages: languages)
        }
    }

    public func unload(_ content: Data) async throws -> Release {
        try await control.run { [self] _ in
            var state: UInt32 = 0
            try engineChecked(content.withView { tr_engine_unload(raw, $0, &state) })
            guard let result = Release(rawValue: state) else { throw EngineError(Int32(TR_PANIC)) }
            return result
        }
    }

    public func trimMemory(_ target: UInt64) async throws -> (released: UInt64, deferred: UInt64) {
        try await control.run { [self] _ in
            var released: UInt64 = 0, deferred: UInt64 = 0
            try engineChecked(tr_engine_trim_memory(raw, target, &released, &deferred))
            return (released, deferred)
        }
    }

    public func invalidate(corrupt content: Data) async throws {
        try await control.run { [self] _ in
            try content.withView { bytes in
                var key = TrModelKey()
                key.content = bytes
                try engineChecked(tr_engine_invalidate(raw, key))
            }
        }
    }

    public func invalidate(revoke key: ModelKey) async throws {
        try await control.run { [self] _ in
            try key.withKey { try engineChecked(tr_engine_invalidate(raw, $0)) }
        }
    }

    public func setMemoryLimit(_ bytes: UInt64) async throws {
        try await control.run { [self] _ in try engineChecked(tr_engine_set_memory_limit(raw, bytes)) }
    }

    public func updateCosts(_ estimates: [Estimate]) async throws {
        guard estimates.count <= 16384, estimates.allSatisfy({ $0.content.count == 32 }) else {
            throw EngineError(Int32(TR_INVALID))
        }
        try await control.run { [self] _ in
            try withBuffers(estimates.map(\.content)) { ids in
                let costs = estimates.enumerated().map { i, v in
                    TrEstimate(content: ids[i], resident: v.resident, loading: v.loading,
                               session: v.session, mapped_allowance: v.mappedAllowance)
                }
                try costs.withUnsafeBufferPointer { buffer in
                    try engineChecked(tr_engine_update_costs(raw, buffer.baseAddress, buffer.count))
                }
            }
        }
    }

    public func setIdleCacheBytes(_ bytes: UInt64?) async throws {
        try await control.run { [self] _ in
            try engineChecked(tr_engine_set_idle_cache(raw, bytes == nil ? 0 : 1, bytes ?? 0))
            policyLock.withLock { configuredIdleCacheBytes = bytes }
        }
    }

    /// Map OS memory warnings (e.g. didReceiveMemoryWarning / DispatchSourceMemoryPressure)
    /// to one-shot cache trimming without cancelling in-flight user translations.
    @discardableResult
    public func handleMemoryPressure(_ level: MemoryPressure) async throws -> (released: UInt64, deferred: UInt64) {
        let target: UInt64
        switch level {
        case .critical:
            target = 0
        case .warning:
            let configured = policyLock.withLock { configuredIdleCacheBytes }
            target = (configured ?? (64 << 20)) / 2
        }
        return try await trimMemory(target)
    }

    public func setMaxTasks(_ limit: Int?) async throws {
        if let limit, limit < 0 { throw EngineError(Int32(TR_INVALID)) }
        try await control.run { [self] _ in
            try engineChecked(tr_engine_set_max_tasks(raw, limit == nil ? 0 : 1, limit ?? 0))
        }
    }

    public func memoryStats() async throws -> MemoryStats {
        try await control.run { [self] _ in
            var v = TrMemoryStats()
            try engineChecked(tr_engine_memory_stats(raw, &v))
            return MemoryStats(resident: v.resident, inFlight: v.in_flight, loading: v.loading,
                               loads: v.loads, hits: v.hits, generation: v.generation,
                               modelEstimate: v.model_estimate, mappedBytes: v.mapped_bytes,
                               mappedAllowance: v.mapped_allowance, idleSessions: v.idle_sessions,
                               requests: v.requests, reserved: v.reserved, results: v.results)
        }
    }

    @discardableResult
    public func preload(_ plan: TranslationPlan) async throws -> [Preload] {
        try await (plan.route == .identity ? control : worker).run { [self] request in
            var states: [UInt32] = [0, 0]
            var fault = TrFault()
            try engineChecked(tr_engine_preload(raw, plan.raw, request.raw, &states, &fault), fault)
            return states.prefix(plan.legs.count).map { Preload(rawValue: $0) ?? .skipped }
        }
    }

    public func translate(text: String, source: String, target: String, tier: Tier = .auto,
                          policy: MatchPolicy = .prefer, allowPivot: Bool = true,
                          mode: Mode = .guarded, format: Format = .automatic,
                          first: ModelKey? = nil, second: ModelKey? = nil) async throws -> EngineRow {
        let plan = try await resolveAsync(source: source, target: target, tier: tier, policy: policy,
                                          allowPivot: allowPivot, mode: mode, format: format,
                                          first: first, second: second)
        return try await translate(text, plan: plan)
    }

    public func translate(_ text: String, plan: TranslationPlan) async throws -> EngineRow {
        try await translateBatch([text], plan: plan)[0]
    }

    public func translateDetailed(_ text: String, plan: TranslationPlan) async throws -> EngineRow {
        try await translateBatchDetailed([text], plan: plan)[0]
    }

    public func translateBatch(_ texts: [String], plan: TranslationPlan) async throws -> [EngineRow] {
        try await run(texts, plan, detailed: false)
    }
    public func translateBatchDetailed(_ texts: [String], plan: TranslationPlan) async throws -> [EngineRow] {
        try await run(texts, plan, detailed: true)
    }
    private func run(_ texts: [String], _ plan: TranslationPlan, detailed: Bool) async throws -> [EngineRow] {
        guard texts.count <= 4096 else { throw EngineError(Int32(TR_RESOURCE_LIMIT)) }
        return try await (plan.route == .identity ? control : worker).run { [self] request in
            // A declared oversize slot is never copied or borrowed by Rust.
            let lengths = texts.map { $0.utf8.count }
            let buffers = texts.indices.map { lengths[$0] > 1 << 20 ? Data() : Data(texts[$0].utf8) }
            return try withBuffers(buffers) { views in
                var inputs = views
                for i in lengths.indices where lengths[i] > 1 << 20 {
                    inputs[i] = TrBytes(data: nil, len: lengths[i])
                }
                var p: OpaquePointer?
                var fault = TrFault()
                let call = detailed ? tr_engine_translate_batch_detailed : tr_engine_translate_batch
                try engineChecked(call(raw, plan.raw, inputs, inputs.count, request.raw, &p, &fault), fault)
                guard let p else { throw EngineError(Int32(TR_PANIC)) }
                defer { tr_result_free(p) }
                var rows = TrRows()
                try engineChecked(tr_result_rows(p, &rows))
                guard rows.count == inputs.count else { throw EngineError(Int32(TR_PANIC)) }
                return UnsafeBufferPointer(start: rows.rows, count: rows.count).map { EngineRow($0, plan: plan) }
            }
        }
    }
}
