import Foundation
import Translations

@main
struct EngineCheck {
    static func main() async throws {
        let args = CommandLine.arguments
        let catalog = try Data(contentsOf: URL(fileURLWithPath: args[1]))
        for storage in [TranslationEngine.Storage.owned, .mappedImmutable] {
            let engine = try TranslationEngine(catalog: catalog, installed: [], storage: storage, capacity: 2)
            do {
                _ = try engine.resolve(source: "en", target: "gu")
                fatalError("expected a key containing NUL")
            } catch let error as EngineError {
                precondition(error.missing.count == 1 && error.missing[0].count == 32)
                precondition(error.missing[0].map { String(format: "%02x", $0) }.joined()
                    == "ccb02bcbd254002abf04b665ca126282a68eca57ac2ebedfca26fd6069879a5f")
            }
            let missing: [Data]
            do {
                _ = try engine.resolve(source: "zh-Hans", target: "ja")
                fatalError("expected missing packages")
            } catch let error as EngineError {
                missing = error.missing
            }
            precondition(missing.count == 2)
            precondition(missing[0].map { String(format: "%02x", $0) }.joined()
                == "2f180544a20d99105522e3bffe42b132da63bd2cca075e8cc62e486e927713ee")
            let installs = zip(missing, args.dropFirst(2)).map {
                TranslationEngine.Installation(content: $0, directory: URL(fileURLWithPath: $1), generation: 1)
            }
            #if !LEGACY_ENGINE_ABI
            // A valid key paired with the wrong test directory must be
            // quarantined. The failing package must reach the Swift host.
            let wrong = TranslationEngine.Installation(content: missing[0],
                directory: URL(fileURLWithPath: args[3]), generation: 1)
            let broken = try TranslationEngine(catalog: catalog, installed: [wrong, installs[1]],
                                               storage: storage, capacity: 1)
            do {
                let bad = try broken.resolve(source: "zh", target: "ja")
                try await broken.preload(bad)
                fatalError("expected integrity error")
            } catch let error as EngineError {
                guard error.code == 19 && error.content == missing[0] && error.repair == [missing[0]] else {
                    print("lost repair key: code", error.code, "repair count", error.repair.count)
                    exit(1)
                }
            }
            try await broken.closeAndWait()
            #endif
            try engine.updateInventory(catalog, installed: installs)
            let plan = try engine.resolve(source: "zh", target: "ja", tier: .balanced, policy: .strict)
            precondition(plan.legs.map(\.content) == missing)
            precondition(plan.route == .pivot && plan.mode == .guarded && plan.format == .natural)
            precondition(plan.legs.map(\.source) == ["zh", "en"] && plan.legs.map(\.target) == ["en", "ja"])
            let legacy = try engine.resolve(source: "zh", target: "ja", mode: .mozilla)
            precondition(legacy.mode == .mozilla && legacy.format == .faithful)
            let invalid = try await engine.translateBatchDetailed([" ", String(repeating: "a", count: 1048577)], plan: plan)
            precondition(invalid[1].error?.input == 1 && invalid[1].error?.stage == .tokenize)
            precondition(invalid[1].error?.repair.isEmpty == true)
            #if !LEGACY_ENGINE_ABI
            precondition(invalid[1].error?.content == missing[0])
            precondition(invalid[1].error?.content(in: plan) == missing[0])
            #endif
            precondition(invalid[0].status == .complete && invalid[1].status == .failed)
            try await engine.preload(plan)
            let text = "明天见。后天好吗？"
            let row = try await engine.translate(text, plan: plan)
            precondition(row.text == "また明日ね。翌日、いい?" && row.status == .complete)
            let detailed = try await engine.translateBatchDetailed([text, " "], plan: plan)
            precondition(detailed.count == 2 && detailed[0].text == row.text && detailed[1].text.isEmpty)
            let value = try await engine.translate(text: "A\0甲", source: "zh-Hans", target: "zh")
            precondition(value.text == "A\0甲")
            let pending = Task { try await engine.translate(String(repeating: text, count: 50), plan: plan) }
            pending.cancel()
            do {
                _ = try await pending.value
                fatalError("expected cancellation")
            } catch is CancellationError {}
            engine.close()
            do {
                _ = try await engine.translate(text, plan: plan)
                fatalError("closed engine")
            } catch let error as EngineError {
                precondition(error.code == 21)
            }
            #if !LEGACY_ENGINE_ABI
            try await verifyManagement(catalog, installs, storage, missing)
            #endif
            print(storage, row.text, row.firstStops.count, row.secondStops.count)
        }
    }

    #if !LEGACY_ENGINE_ABI
    static func verifyManagement(_ catalog: Data, _ installs: [TranslationEngine.Installation],
                                 _ storage: TranslationEngine.Storage, _ ids: [Data]) async throws {
        let engine = try await TranslationEngine.open(catalog: catalog, installed: [], storage: storage,
                                                      capacity: 2, parallelism: 2)
        try await engine.updateInventoryAsync(catalog, installed: installs)
        let inventory = try await engine.listInventory()
        precondition(inventory.models.count == 117 && inventory.languages.count == 3245)
        let p = try await engine.resolveAsync(source: "zh", target: "ja")
        let locked = try await engine.resolveAsync(source: "zh", target: "ja",
                                                   first: p.legs[0].key, second: p.legs[1].key)
        precondition(locked.legs.map(\.content) == ids)
        let firstLoad = try await engine.preload(locked)
        precondition(firstLoad == [.loaded, .loaded])
        let release = try await engine.unload(ids[0])
        precondition(release == .released)
        let trim = try await engine.trimMemory(0)
        precondition(trim.released > 0 && trim.deferred == 0)
        try await engine.setIdleCacheBytes(0)
        let skipped = try await engine.preload(locked)
        precondition(skipped == [.skipped, .skipped])
        try await engine.setIdleCacheBytes(nil)
        try await engine.setMaxTasks(4)
        try await engine.setMaxTasks(nil)
        let reloaded = try await engine.preload(locked)
        precondition(reloaded == [.loaded, .loaded])
        let cached = try await engine.preload(locked)
        precondition(cached == [.resident, .resident])
        let stats = try await engine.memoryStats()
        precondition(stats.loads == 4 && stats.resident == 2 && stats.hits >= 2)

        // Observe two simultaneous active jobs, then exercise both backpressure
        // and the independent identity path. No assumption about model latency.
        let identity = try await engine.resolveAsync(source: "zh-CN", target: "zh")
        let text = String(repeating: "明天见。后天好吗？\n", count: 500)
        let active = (0..<2).map { _ in Task { try await engine.translate(text, plan: p) } }
        let timeout = ContinuousClock.now + .seconds(10)
        while try await engine.memoryStats().inFlight < 2 {
            precondition(ContinuousClock.now < timeout)
            await Task.yield()
        }
        do {
            _ = try await engine.translate("其他请求", plan: p)
            fatalError("expected busy")
        } catch let error as EngineError { precondition(error.code == 10) }
        let same = try await engine.translate("A\0甲", plan: identity)
        precondition(same.text == "A\0甲")
        for task in active { task.cancel() }
        for task in active {
            do { _ = try await task.value; fatalError("expected cancellation") }
            catch is CancellationError {}
        }
        for id in ids { try await engine.invalidate(corrupt: id) }
        do {
            _ = try await engine.resolveAsync(source: "zh", target: "ja")
            fatalError("expected both repair keys")
        } catch let error as EngineError {
            precondition(error.code == 19 && error.hop == 1)
            precondition(error.content == ids[0] && error.repair == ids)
        }
        try await engine.closeAndWait()
        let closed = try await engine.memoryStats()
        precondition(closed.inFlight == 0 && closed.loading == 0 && closed.resident == 0)

        let unknownBudget = TranslationEngine.Budget(limit: 140, estimates: [])
        let missingCost = try await TranslationEngine.open(catalog: catalog, installed: installs,
                                                           storage: storage, capacity: 1,
                                                           budget: unknownBudget)
        do {
            _ = try await missingCost.resolveAsync(source: "zh", target: "ja")
            fatalError("expected budget unknown")
        } catch let error as EngineError {
            precondition(error.code == 20 && error.hop == 1)
            precondition(error.content == ids[0] && error.repair.isEmpty && error.missing.isEmpty)
        }
        let estimates = ids.map {
            TranslationEngine.Estimate(content: $0, resident: 40, loading: 100, session: 5)
        }
        try await missingCost.updateCosts(estimates)
        _ = try await missingCost.resolveAsync(source: "zh", target: "ja")
        try await missingCost.closeAndWait()

        // Queued cancellation must release permits immediately without waiting for running work.
        let queued = try await TranslationEngine.open(catalog: catalog, installed: installs,
                                                      storage: storage, capacity: 2, parallelism: 1,
                                                      budget: TranslationEngine.Budget(limit: 512 << 20, autoEstimate: true))
        let qPlan = try await queued.resolveAsync(source: "zh", target: "ja")
        try await queued.preload(qPlan)
        let blocker = Task { try await queued.translate(text, plan: qPlan) }
        let qTimeout = ContinuousClock.now + .seconds(10)
        while try await queued.memoryStats().inFlight < 1 {
            precondition(ContinuousClock.now < qTimeout)
            await Task.yield()
        }
        let waiter = Task { try await queued.translate("排队取消测试", plan: qPlan) }
        try await Task.sleep(for: .milliseconds(20))
        waiter.cancel()
        do { _ = try await waiter.value; fatalError("expected immediate queued cancellation") }
        catch is CancellationError {}
        // Permit must already be back so another waiter can queue instead of failing with TR_BUSY.
        let secondWaiter = Task { try await queued.translate("排队恢复", plan: qPlan) }
        try await Task.sleep(for: .milliseconds(10))
        secondWaiter.cancel()
        do { _ = try await secondWaiter.value; fatalError("expected cancellation") }
        catch is CancellationError {}
        blocker.cancel()
        do { _ = try await blocker.value; fatalError("expected cancellation") }
        catch is CancellationError {}
        let damagedInstall = [
            TranslationEngine.Installation(content: ids[0], directory: installs[0].directory, generation: 1, health: .corrupt),
            installs[1]
        ]
        try await queued.updateInventoryAsync(catalog, installed: damagedInstall)
        do {
            _ = try await queued.resolveAsync(source: "zh", target: "ja")
            fatalError("expected corrupt health refusal")
        } catch let error as EngineError {
            precondition(error.code == 19 && error.content == ids[0])
        }
        try await queued.closeAndWait()

        let budget = TranslationEngine.Budget(limit: 139, estimates: estimates)
        let limited = try await TranslationEngine.open(catalog: catalog, installed: installs,
                                                       storage: storage, capacity: 1, budget: budget)
        do {
            _ = try await limited.resolveAsync(source: "zh", target: "ja")
            fatalError("expected budget refusal")
        } catch let error as EngineError { precondition(error.code == 7) }
        try await limited.setMemoryLimit(140)
        let accepted = try await limited.resolveAsync(source: "zh", target: "ja")
        try await limited.invalidate(revoke: accepted.legs[0].key)
        do {
            try await limited.preload(accepted)
            fatalError("expected stale plan")
        } catch let error as EngineError {
            precondition(error.code == 22 && error.content == ids[0])
        }
        try await limited.closeAndWait()

        // closeAndWait must not occupy the control queue or fail with TR_BUSY when capacity == 1.
        let single = try await TranslationEngine.open(catalog: catalog, installed: installs,
                                                      storage: storage, capacity: 1, parallelism: 1)
        let singlePlan = try await single.resolveAsync(source: "zh", target: "ja")
        try await single.preload(singlePlan)
        let busyJob = Task { try await single.translate(text, plan: singlePlan) }
        let busyTimeout = ContinuousClock.now + .seconds(10)
        while try await single.memoryStats().inFlight < 1 {
            precondition(ContinuousClock.now < busyTimeout)
            await Task.yield()
        }
        let closingA = Task { try await single.closeAndWait() }
        let closingB = Task { try await single.closeAndWait() }
        while true {
            precondition(ContinuousClock.now < busyTimeout)
            do {
                _ = try await single.resolveAsync(source: "zh", target: "ja")
                await Task.yield()
            } catch let error as EngineError {
                precondition(error.code == 21)
                break
            }
        }
        let whileClosing = try await single.memoryStats()
        precondition(whileClosing.inFlight >= 1)
        busyJob.cancel()
        do { _ = try await busyJob.value; fatalError("expected cancellation") }
        catch is CancellationError {}
        try await closingA.value
        try await closingB.value
        let drained = try await single.memoryStats()
        precondition(drained.inFlight == 0 && drained.loading == 0 && drained.resident == 0)

        let profiled = try await TranslationEngine.open(catalog: catalog, installed: installs,
                                                        profile: .standard, storage: storage)
        let pPlan = try await profiled.resolveAsync(source: "zh-Hans", target: "ja-Jpan-JP")
        _ = try await profiled.preload(pPlan)
        let pRow = try await profiled.translate("明天见。后天好吗？", plan: pPlan)
        precondition(pRow.status == .complete && pRow.text == "また明日ね。翌日、いい?")
        _ = try await profiled.handleMemoryPressure(.warning)
        let crit = try await profiled.handleMemoryPressure(.critical)
        let afterCrit = try await profiled.memoryStats()
        precondition(crit.deferred == 0 && afterCrit.resident == 0)
        try await profiled.closeAndWait()

        // ModelStore: staging -> SHA-256 commit -> translate -> markCorrupt -> re-commit gen+1 -> reclaimUnused
        let storeRoot = FileManager.default.temporaryDirectory
            .appendingPathComponent("translations-swift-store-\(UUID().uuidString)", isDirectory: true)
        defer { try? FileManager.default.removeItem(at: storeRoot) }
        let store = try ModelStore(root: storeRoot)
        for inst in installs {
            let stg = try store.stagingDirectory(for: inst.content)
            let files = try FileManager.default.contentsOfDirectory(at: inst.directory, includingPropertiesForKeys: nil)
            var digests: [String: Data] = [:]
            for f in files where !f.lastPathComponent.hasPrefix(".") {
                let dst = stg.appendingPathComponent(f.lastPathComponent)
                try FileManager.default.copyItem(at: f, to: dst)
                digests[f.lastPathComponent] = try ModelStore.sha256(of: dst)
            }
            _ = try store.commit(content: inst.content, fromStaging: stg, expectedFileSha256: digests)
        }
        let storedEngine = try await TranslationEngine.open(
            catalog: catalog, installed: store.installations(), profile: .standard, storage: storage
        )
        let storedRow = try await storedEngine.translate(text: "明天见。后天好吗？", source: "zh-Hans", target: "ja-Jpan-JP")
        precondition(storedRow.status == .complete && storedRow.text == "また明日ね。翌日、いい?")
        try store.markCorrupt([ids[0]])
        try await storedEngine.updateInventoryAsync(catalog, installed: store.installations())
        do {
            _ = try await storedEngine.resolveAsync(source: "zh-Hans", target: "ja-Jpan-JP")
            fatalError("expected corrupt health from ModelStore")
        } catch let err as EngineError {
            precondition(err.code == 19 && err.content == ids[0])
        }
        // Re-commit ids[0] at a higher generation and verify hot recovery + reclaimUnused.
        let restage = try store.stagingDirectory(for: ids[0])
        for f in try FileManager.default.contentsOfDirectory(at: installs[0].directory, includingPropertiesForKeys: nil)
            where !f.lastPathComponent.hasPrefix(".") {
            try FileManager.default.copyItem(at: f, to: restage.appendingPathComponent(f.lastPathComponent))
        }
        let upgraded = try store.commit(content: ids[0], fromStaging: restage)
        precondition(upgraded.generation > 2)
        try await storedEngine.updateInventoryAsync(catalog, installed: store.installations())
        let recovered = try await storedEngine.translate(text: "明天见。后天好吗？", source: "zh-Hans", target: "ja-Jpan-JP")
        precondition(recovered.text == "また明日ね。翌日、いい?")
        try await storedEngine.closeAndWait()
        let reclaimed = try store.reclaimUnused()
        precondition(reclaimed >= 1)
        let reopened = try ModelStore(root: storeRoot, pruneStaleOnOpen: true)
        precondition(reopened.installations().count == 2)
        print("Swift management, locks, budgets, profiles, ModelStore, bounded concurrency, identity and repair OK")
    }
    #endif
}
