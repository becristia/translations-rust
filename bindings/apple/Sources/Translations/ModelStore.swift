// SPDX-License-Identifier: Apache-2.0
// Immutable generation-versioned local model store for TranslationEngine.
import CryptoKit
import Foundation

public enum ModelStoreError: Error, Sendable {
    case invalidContentKey
    case invalidStagingDirectory
    case symlinkRejected(String)
    case missingExpectedFile(String)
    case digestMismatch(String)
    case corruptedState(String)
}

/// Manages immutable, generation-versioned model package directories on disk so
/// `TranslationEngine.Storage.mappedImmutable` never observes in-place overwrites
/// or truncation while readers hold active mappings.
///
/// Recommended lifecycle:
/// 1. Open `ModelStore(root:)` **before** `TranslationEngine.open(...)` so orphaned
///    staging folders and superseded generations are safely pruned with zero active mmaps.
/// 2. Pass `store.installations()` to `TranslationEngine.open` and `updateInventory`.
/// 3. For `EngineError.missing` or `EngineError.repair`, download into
///    `stagingDirectory(for:)`, call `commit(content:fromStaging:expectedFileSha256:)`,
///    then `engine.updateInventory(catalog, installed: store.installations())`.
/// 4. Call `reclaimUnused()` only after `engine.unload(content) == .released` or
///    `await engine.closeAndWait()`.
public final class ModelStore: @unchecked Sendable {
    private struct Entry {
        var generation: UInt64
        var health: TranslationEngine.Health
    }

    public let root: URL
    private let modelsRoot: URL
    private let stagingRoot: URL
    private let stateURL: URL
    private let lock = NSLock()
    private var nextGeneration: UInt64 = 1
    private var entries: [String: Entry] = [:]

    public init(root: URL, pruneStaleOnOpen: Bool = true) throws {
        let resolved = root.standardizedFileURL.resolvingSymlinksInPath()
        self.root = resolved
        self.modelsRoot = resolved.appendingPathComponent("models", isDirectory: true)
        self.stagingRoot = resolved.appendingPathComponent(".staging", isDirectory: true)
        self.stateURL = resolved.appendingPathComponent("state.v1", isDirectory: false)

        let fm = FileManager.default
        try fm.createDirectory(at: modelsRoot, withIntermediateDirectories: true)
        try fm.createDirectory(at: stagingRoot, withIntermediateDirectories: true)
        try Self.applyAppleProtection(resolved)
        try loadStateLocked()
        if pruneStaleOnOpen {
            _ = try reclaimUnusedLocked()
        }
    }

    /// Creates a fresh isolated staging directory for downloading a model package.
    public func stagingDirectory(for content: Data) throws -> URL {
        let hex = try Self.encodeHex(content)
        let dir = stagingRoot.appendingPathComponent("\(hex)-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        try Self.applyAppleProtection(dir)
        return dir
    }

    /// Validates a populated staging directory, atomically moves it to an immutable
    /// generation directory, persists `state.v1`, and returns the new installation record.
    @discardableResult
    public func commit(
        content: Data,
        fromStaging staging: URL,
        expectedFileSha256: [String: Data]? = nil
    ) throws -> TranslationEngine.Installation {
        let hex = try Self.encodeHex(content)
        let fm = FileManager.default
        let stagingResolved = staging.standardizedFileURL.resolvingSymlinksInPath()
        var isDir: ObjCBool = false
        guard fm.fileExists(atPath: stagingResolved.path, isDirectory: &isDir), isDir.boolValue else {
            throw ModelStoreError.invalidStagingDirectory
        }

        let items = try fm.contentsOfDirectory(
            at: stagingResolved,
            includingPropertiesForKeys: [.isRegularFileKey, .isSymbolicLinkKey],
            options: [.skipsHiddenFiles]
        )
        guard !items.isEmpty else { throw ModelStoreError.invalidStagingDirectory }

        var byName: [String: URL] = [:]
        for item in items {
            let rv = try item.resourceValues(forKeys: [.isRegularFileKey, .isSymbolicLinkKey])
            if rv.isSymbolicLink == true || rv.isRegularFile != true {
                throw ModelStoreError.symlinkRejected(item.lastPathComponent)
            }
            try Self.applyAppleProtection(item)
            byName[item.lastPathComponent] = item
        }

        if let expected = expectedFileSha256 {
            for (name, digest) in expected {
                guard let fileURL = byName[name] else {
                    throw ModelStoreError.missingExpectedFile(name)
                }
                let actual = try Self.sha256(of: fileURL)
                guard actual == digest else {
                    throw ModelStoreError.digestMismatch(name)
                }
            }
        }

        return try lock.withLock {
            let gen = nextGeneration
            nextGeneration += 1
            let pkgParent = modelsRoot.appendingPathComponent(hex, isDirectory: true)
            try fm.createDirectory(at: pkgParent, withIntermediateDirectories: true)
            let dest = pkgParent.appendingPathComponent("g\(gen)", isDirectory: true)
            if fm.fileExists(atPath: dest.path) {
                try fm.removeItem(at: dest)
            }
            try fm.moveItem(at: stagingResolved, to: dest)
            try Self.applyAppleProtection(dest)
            entries[hex] = Entry(generation: gen, health: .verified)
            try saveStateLocked()
            return TranslationEngine.Installation(
                content: content,
                directory: dest,
                generation: gen,
                health: .verified
            )
        }
    }

    /// Persists quarantine health for packages reported in `EngineError.repair`.
    public func markCorrupt(_ repairKeys: [Data]) throws {
        try lock.withLock {
            var changed = false
            for key in repairKeys {
                let hex = try Self.encodeHex(key)
                if var entry = entries[hex], entry.health != .corrupt {
                    entry.health = .corrupt
                    entries[hex] = entry
                    changed = true
                }
            }
            if changed { try saveStateLocked() }
        }
    }

    /// Deregisters a model from `state.v1`. Directories remain intact until `reclaimUnused()`.
    public func remove(content: Data) throws {
        let hex = try Self.encodeHex(content)
        try lock.withLock {
            if entries.removeValue(forKey: hex) != nil {
                try saveStateLocked()
            }
        }
    }

    /// Returns the active installation snapshot ready for `TranslationEngine.open` / `updateInventory`.
    public func installations() -> [TranslationEngine.Installation] {
        lock.withLock {
            entries.keys.sorted().compactMap { hex in
                guard let entry = entries[hex], let content = Self.decodeHex(hex) else { return nil }
                let dir = modelsRoot
                    .appendingPathComponent(hex, isDirectory: true)
                    .appendingPathComponent("g\(entry.generation)", isDirectory: true)
                return TranslationEngine.Installation(
                    content: content,
                    directory: dir,
                    generation: entry.generation,
                    health: entry.health
                )
            }
        }
    }

    /// Removes orphaned `.staging/` directories and unreferenced model generations.
    /// Call ONLY when no active `TranslationEngine` readers hold superseded generations
    /// (e.g. before `open()`, after `unload() == .released`, or after `closeAndWait()`).
    @discardableResult
    public func reclaimUnused() throws -> Int {
        try lock.withLock { try reclaimUnusedLocked() }
    }

    /// Computes streaming SHA-256 of a file in 64 KiB chunks.
    public static func sha256(of file: URL) throws -> Data {
        let handle = try FileHandle(forReadingFrom: file)
        defer { try? handle.close() }
        var hasher = SHA256()
        while let chunk = try handle.read(upToCount: 65_536), !chunk.isEmpty {
            hasher.update(data: chunk)
        }
        return Data(hasher.finalize())
    }

    private func loadStateLocked() throws {
        let fm = FileManager.default
        guard fm.fileExists(atPath: stateURL.path) else { return }
        let raw = try String(contentsOf: stateURL, encoding: .utf8)
        let lines = raw.split(whereSeparator: \.isNewline)
        guard let header = lines.first else { return }
        let headerParts = header.split(separator: " ")
        guard headerParts.count == 2, headerParts[0] == "v1",
              let parsedNext = UInt64(headerParts[1]), parsedNext >= 1 else {
            throw ModelStoreError.corruptedState("invalid header")
        }
        var loaded: [String: Entry] = [:]
        var maxGen: UInt64 = 0
        for line in lines.dropFirst() {
            let parts = line.split(separator: " ")
            guard parts.count == 3, parts[0].count == 64,
                  Self.decodeHex(String(parts[0])) != nil,
                  let gen = UInt64(parts[1]), gen >= 1,
                  let rawHealth = UInt32(parts[2]),
                  let health = TranslationEngine.Health(rawValue: rawHealth),
                  health == .verified || health == .corrupt else {
                throw ModelStoreError.corruptedState(String(line))
            }
            let hex = String(parts[0])
            let dir = modelsRoot
                .appendingPathComponent(hex, isDirectory: true)
                .appendingPathComponent("g\(gen)", isDirectory: true)
            if fm.fileExists(atPath: dir.path) {
                loaded[hex] = Entry(generation: gen, health: health)
                if gen > maxGen { maxGen = gen }
            }
        }
        entries = loaded
        nextGeneration = max(parsedNext, maxGen + 1)
    }

    private func saveStateLocked() throws {
        var lines = ["v1 \(nextGeneration)"]
        for hex in entries.keys.sorted() {
            if let entry = entries[hex] {
                lines.append("\(hex) \(entry.generation) \(entry.health.rawValue)")
            }
        }
        let payload = Data((lines.joined(separator: "\n") + "\n").utf8)
        #if os(iOS)
        try payload.write(to: stateURL, options: [.atomic, .completeFileProtectionUntilFirstUserAuthentication])
        #else
        try payload.write(to: stateURL, options: [.atomic])
        #endif
        try Self.applyAppleProtection(stateURL)
    }

    private func reclaimUnusedLocked() throws -> Int {
        let fm = FileManager.default
        var removed = 0
        if let staged = try? fm.contentsOfDirectory(at: stagingRoot, includingPropertiesForKeys: nil) {
            for item in staged {
                try? fm.removeItem(at: item)
                removed += 1
            }
        }
        if let pkgs = try? fm.contentsOfDirectory(at: modelsRoot, includingPropertiesForKeys: nil) {
            for pkgDir in pkgs {
                let hex = pkgDir.lastPathComponent
                let active = entries[hex].map { "g\($0.generation)" }
                if let gens = try? fm.contentsOfDirectory(at: pkgDir, includingPropertiesForKeys: nil) {
                    for genDir in gens where genDir.lastPathComponent != active {
                        try? fm.removeItem(at: genDir)
                        removed += 1
                    }
                }
                if active == nil {
                    try? fm.removeItem(at: pkgDir)
                }
            }
        }
        return removed
    }

    private static func applyAppleProtection(_ url: URL) throws {
        var mutableURL = url
        var values = URLResourceValues()
        values.isExcludedFromBackup = true
        try? mutableURL.setResourceValues(values)
        #if os(iOS)
        try? FileManager.default.setAttributes(
            [.protectionKey: FileProtectionType.completeUntilFirstUserAuthentication],
            ofItemAtPath: url.path
        )
        #endif
    }

    private static func encodeHex(_ data: Data) throws -> String {
        guard data.count == 32 else { throw ModelStoreError.invalidContentKey }
        return data.map { String(format: "%02x", $0) }.joined()
    }

    private static func decodeHex(_ hex: String) -> Data? {
        guard hex.count == 64 else { return nil }
        var out = Data(capacity: 32)
        var idx = hex.startIndex
        for _ in 0..<32 {
            let next = hex.index(idx, offsetBy: 2)
            guard let byte = UInt8(hex[idx..<next], radix: 16) else { return nil }
            out.append(byte)
            idx = next
        }
        return out
    }
}
