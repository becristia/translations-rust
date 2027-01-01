// SPDX-License-Identifier: Apache-2.0
// Two-tab offline translation example app for iOS 16+ (Translate + Offline Model Downloads).
import Foundation
import SwiftUI
import Translations
import zlib
#if canImport(UIKit)
import UIKit
#elseif canImport(AppKit)
import AppKit
#endif

@main
struct TranslationDemo: App {
    @StateObject private var app = TranslationAppModel()

    var body: some Scene {
        WindowGroup {
            TabView {
                TranslateTabView(app: app)
                    .tabItem { Label("Translate", systemImage: "character.book.closed.fill") }
                ModelsTabView(app: app)
                    .tabItem { Label("Models", systemImage: "arrow.down.circle.fill") }
            }
            .tint(AppTheme.cobalt)
            .preferredColorScheme(.light)
            .task { await app.bootstrap() }
            #if canImport(UIKit)
            .onReceive(NotificationCenter.default.publisher(for: UIApplication.didReceiveMemoryWarningNotification)) { _ in
                Task { await app.handleMemoryWarning() }
            }
            #endif
        }
        #if os(macOS)
        .defaultSize(width: 460, height: 780)
        #endif
    }
}

// MARK: - Download Manifest & Languages

private struct DownloadFileSpec: Decodable, Sendable {
    let name: String
    let path: String
    let size: UInt64
    let sha256: String
}

private struct DownloadModelSpec: Decodable, Identifiable, Sendable {
    let content: String
    let source: String
    let target: String
    let version: String
    let architecture: String
    let totalBytes: UInt64
    let files: [DownloadFileSpec]

    var id: String { content }
    var pairTitle: String { "\u{200E}\u{2066}\(LanguageCatalog.displayName(source))\u{2069} → \u{2066}\(LanguageCatalog.displayName(target))\u{2069}" }
    var sizeText: String { ByteCountFormatter.string(fromByteCount: Int64(totalBytes), countStyle: .file) }
}

private struct DownloadsManifest: Decodable, Sendable {
    let baseUrl: String
    let models: [DownloadModelSpec]
}

private struct LanguageOption: Identifiable, Hashable {
    let code: String
    let name: String
    var id: String { code }
}

private enum LanguageCatalog {
    static let featured: [LanguageOption] = [
        .init(code: "zh", name: "中文"),
        .init(code: "en", name: "English"),
        .init(code: "ja", name: "日本語"),
        .init(code: "ko", name: "한국어"),
        .init(code: "es", name: "Español"),
        .init(code: "de", name: "Deutsch"),
        .init(code: "fr", name: "Français"),
        .init(code: "ar", name: "العربية"),
        .init(code: "ru", name: "Русский"),
        .init(code: "pt", name: "Português"),
        .init(code: "it", name: "Italiano"),
        .init(code: "da", name: "Dansk"),
        .init(code: "nl", name: "Nederlands"),
        .init(code: "pl", name: "Polski"),
        .init(code: "tr", name: "Türkçe"),
        .init(code: "vi", name: "Tiếng Việt"),
    ]

    static let samplePhrases: [String: String] = [
        "zh": "明天见。今天的会议改到下午三点开始，请准时参加。",
        "en": "Good morning! The offline translation engine runs completely on-device without internet.",
        "ja": "おはようございます。今日の会議は午後三時に変更になりました。",
        "ko": "안녕하세요. 오프라인 번역 엔진이 네트워크 없이 기기에서 바로 동작합니다.",
        "es": "Hola, mundo. Esta es una prueba de traducción sin conexión.",
        "de": "Guten Morgen. Die Offline-Übersetzung funktioniert direkt auf dem Gerät.",
        "fr": "Bonjour ! La traduction hors ligne fonctionne directement sur votre appareil.",
        "ar": "مرحبا. يعمل محرك الترجمة الفورية دون اتصال بالإنترنت مباشرة على الجهاز.",
    ]

    static func displayName(_ code: String) -> String {
        if let hit = featured.first(where: { $0.code == code }) { return hit.name }
        return Locale.current.localizedString(forLanguageCode: code) ?? code.uppercased()
    }
}

// MARK: - Streaming Gzip Helper (Darwin zlib)

private enum GzipError: Error {
    case invalidSource
    case inflateInitFailed
    case inflateFailed(Int32)
}

private func gunzipFile(from sourceURL: URL, to destURL: URL) throws {
    let input = try FileHandle(forReadingFrom: sourceURL)
    defer { try? input.close() }
    FileManager.default.createFile(atPath: destURL.path, contents: nil)
    let output = try FileHandle(forWritingTo: destURL)
    defer { try? output.close() }

    var stream = z_stream()
    let initStatus = inflateInit2_(&stream, 16 + MAX_WBITS, ZLIB_VERSION, Int32(MemoryLayout<z_stream>.size))
    guard initStatus == Z_OK else { throw GzipError.inflateInitFailed }
    defer { inflateEnd(&stream) }

    var outBuf = [UInt8](repeating: 0, count: 65_536)
    var finished = false
    while !finished {
        guard let chunk = try input.read(upToCount: 65_536), !chunk.isEmpty else { break }
        try chunk.withUnsafeBytes { raw in
            guard let base = raw.bindMemory(to: Bytef.self).baseAddress else { return }
            stream.next_in = UnsafeMutablePointer(mutating: base)
            stream.avail_in = uInt(chunk.count)
            repeat {
                let status: Int32 = outBuf.withUnsafeMutableBytes { outRaw in
                    let outPtr = outRaw.bindMemory(to: Bytef.self).baseAddress!
                    stream.next_out = outPtr
                    stream.avail_out = uInt(outRaw.count)
                    return inflate(&stream, Z_NO_FLUSH)
                }
                let produced = outBuf.count - Int(stream.avail_out)
                if produced > 0 {
                    try output.write(contentsOf: outBuf.prefix(produced))
                }
                if status == Z_STREAM_END {
                    finished = true
                    break
                }
                if status == Z_BUF_ERROR && stream.avail_in == 0 {
                    break
                }
                if status != Z_OK && status != Z_BUF_ERROR {
                    throw GzipError.inflateFailed(status)
                }
            } while stream.avail_out == 0 || stream.avail_in > 0
        }
    }
    guard finished else { throw GzipError.invalidSource }
}

private func hexToData(_ hex: String) -> Data? {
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

private func dataToHex(_ data: Data) -> String {
    data.map { String(format: "%02x", $0) }.joined()
}

// MARK: - App ViewModel

@MainActor
private final class TranslationAppModel: ObservableObject {
    @Published var sourceLang = "zh"
    @Published var targetLang = "en"
    @Published var inputText = LanguageCatalog.samplePhrases["zh"] ?? ""
    @Published var outputText = ""
    @Published var routeBadge = ""
    @Published var latencyBadge = ""
    @Published var errorBanner = ""
    @Published var isReady = false
    @Published var isTranslating = false

    @Published var missingKeys: [String] = []
    @Published var repairKeys: [String] = []
    @Published var models: [DownloadModelSpec] = []
    @Published var installedHex: Set<String> = []
    @Published var corruptHex: Set<String> = []
    @Published var downloadProgress: [String: Double] = [:]
    @Published var statusMessage = ""

    private var baseURL = ""
    private var catalogData = Data()
    private var store: ModelStore?
    private var engine: TranslationEngine?
    private var translateTask: Task<Void, Never>?
    private var downloadTasks: [String: Task<Void, Never>] = [:]
    private var modelByHex: [String: DownloadModelSpec] = [:]

    var installedTotalBytes: UInt64 {
        models.filter { installedHex.contains($0.content) }.reduce(0) { $0 + $1.totalBytes }
    }

    var missingTotalBytes: UInt64 {
        missingKeys.compactMap { modelByHex[$0]?.totalBytes }.reduce(0, +)
    }

    var isDownloadingMissing: Bool {
        missingKeys.contains { downloadProgress[$0] != nil }
    }

    func bootstrap() async {
        guard engine == nil else { return }
        do {
            let (catURL, dlURL) = try locateAssets()
            let cat = try Data(contentsOf: catURL)
            let manifest = try JSONDecoder().decode(DownloadsManifest.self, from: Data(contentsOf: dlURL))
            catalogData = cat
            baseURL = manifest.baseUrl
            models = manifest.models
            modelByHex = Dictionary(uniqueKeysWithValues: manifest.models.map { ($0.content, $0) })

            let appSupport = try FileManager.default.url(
                for: .applicationSupportDirectory, in: .userDomainMask, appropriateFor: nil, create: true
            )
            let modelStore = try ModelStore(
                root: appSupport.appendingPathComponent("translations-models", isDirectory: true),
                pruneStaleOnOpen: true
            )
            store = modelStore
            syncInstalledSets()

            engine = try await TranslationEngine.open(
                catalog: cat,
                installed: modelStore.installations(),
                profile: .standard
            )
            isReady = true
            await refreshRouteState()
        } catch {
            errorBanner = "Initialization failed: \(error.localizedDescription)"
        }
    }

    private func locateAssets() throws -> (URL, URL) {
        if let c = Bundle.main.url(forResource: "mobile", withExtension: "bin", subdirectory: "Resources")
            ?? Bundle.main.url(forResource: "mobile", withExtension: "bin"),
           let d = Bundle.main.url(forResource: "downloads", withExtension: "json", subdirectory: "Resources")
            ?? Bundle.main.url(forResource: "downloads", withExtension: "json") {
            return (c, d)
        }
        let docs = URL.documentsDirectory
        let c = docs.appending(path: "mobile.bin")
        let d = docs.appending(path: "downloads.json")
        guard FileManager.default.fileExists(atPath: c.path),
              FileManager.default.fileExists(atPath: d.path) else {
            throw NSError(domain: "TranslationDemo", code: 1, userInfo: [
                NSLocalizedDescriptionKey: "Missing bundled mobile.bin / downloads.json. Build via bindings/apple/build.sh."
            ])
        }
        return (c, d)
    }

    private func syncInstalledSets() {
        guard let store else { return }
        var verified = Set<String>()
        var corrupt = Set<String>()
        for inst in store.installations() {
            let hex = dataToHex(inst.content)
            if inst.health == .corrupt {
                corrupt.insert(hex)
            } else if inst.health == .verified {
                verified.insert(hex)
            }
        }
        installedHex = verified
        corruptHex = corrupt
    }

    func refreshRouteState() async {
        guard let engine else { return }
        missingKeys = []
        repairKeys = []
        routeBadge = ""
        errorBanner = ""
        do {
            let plan = try await engine.resolveAsync(source: sourceLang, target: targetLang)
            switch plan.route {
            case .identity: routeBadge = "Same language"
            case .direct: routeBadge = "Direct · Offline"
            case .pivot: routeBadge = "Pivot via English · Offline"
            }
        } catch let err as EngineError {
            if err.code == 26 {
                missingKeys = err.missing.map(dataToHex)
            } else if err.code == 19 {
                repairKeys = err.repair.map(dataToHex)
                if let store {
                    try? store.markCorrupt(err.repair)
                    syncInstalledSets()
                }
            } else {
                errorBanner = err.localizedDescription
            }
        } catch {
            errorBanner = error.localizedDescription
        }
    }

    func swapLanguages() {
        let prevSrc = sourceLang
        sourceLang = targetLang
        targetLang = prevSrc
        if !outputText.isEmpty {
            inputText = outputText
            outputText = ""
            latencyBadge = ""
        } else if let sample = LanguageCatalog.samplePhrases[sourceLang] {
            inputText = sample
        }
        Task { await refreshRouteState() }
    }

    func translate() {
        guard let engine else { return }
        let trimmed = inputText.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else { return }
        translateTask?.cancel()
        errorBanner = ""
        isTranslating = true
        let src = sourceLang
        let dst = targetLang
        let text = inputText
        translateTask = Task {
            defer {
                isTranslating = false
                translateTask = nil
            }
            do {
                let plan = try await engine.resolveAsync(source: src, target: dst)
                let t0 = ContinuousClock.now
                let row = try await engine.translate(text, plan: plan)
                let elapsed = t0.duration(to: .now).asMilliseconds
                outputText = row.text
                latencyBadge = String(format: "%.1f ms", elapsed)
                routeBadge = plan.route == .pivot ? "Pivot via English · Offline" :
                    (plan.route == .direct ? "Direct · Offline" : "Same language")
                missingKeys = []
                repairKeys = []
            } catch is CancellationError {
                statusMessage = "Translation cancelled"
            } catch let err as EngineError {
                if err.code == 26 {
                    missingKeys = err.missing.map(dataToHex)
                } else if err.code == 19 {
                    repairKeys = err.repair.map(dataToHex)
                    if let store {
                        try? store.markCorrupt(err.repair)
                        syncInstalledSets()
                    }
                    errorBanner = "Corrupt model detected. Tap Repair to re-download."
                } else {
                    errorBanner = err.localizedDescription
                }
            } catch {
                errorBanner = error.localizedDescription
            }
        }
    }

    func cancelTranslation() {
        translateTask?.cancel()
    }

    func downloadMissingAndTranslate() {
        let keys = repairKeys.isEmpty ? missingKeys : repairKeys
        guard !keys.isEmpty else { return }
        Task {
            for key in keys {
                if let existing = downloadTasks[key] {
                    await existing.value
                } else {
                    let task = Task { await self.downloadModelSync(hex: key) }
                    downloadTasks[key] = task
                    await task.value
                }
            }
            await refreshRouteState()
            if missingKeys.isEmpty && repairKeys.isEmpty && !inputText.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
                translate()
            }
        }
    }

    func startDownload(hex: String) {
        guard downloadTasks[hex] == nil else { return }
        downloadTasks[hex] = Task {
            await downloadModelSync(hex: hex)
        }
    }

    func cancelDownload(hex: String) {
        downloadTasks[hex]?.cancel()
        downloadTasks[hex] = nil
        downloadProgress[hex] = nil
    }

    private func downloadModelSync(hex: String) async {
        guard let spec = modelByHex[hex], let keyData = hexToData(hex), let store, let engine else { return }
        downloadProgress[hex] = 0.02
        errorBanner = ""
        var staging: URL?
        defer {
            downloadProgress[hex] = nil
            downloadTasks[hex] = nil
        }
        do {
            let stg = try store.stagingDirectory(for: keyData)
            staging = stg
            var expectedDigests: [String: Data] = [:]
            let totalFiles = Double(max(spec.files.count, 1))
            for (index, fileSpec) in spec.files.enumerated() {
                try Task.checkCancellation()
                guard let url = URL(string: "\(baseURL)/\(fileSpec.path)"),
                      let digest = hexToData(fileSpec.sha256) else {
                    throw NSError(domain: "TranslationDemo", code: 2, userInfo: [
                        NSLocalizedDescriptionKey: "Invalid manifest entry for \(fileSpec.name)"
                    ])
                }
                let (tmpFile, response) = try await URLSession.shared.download(from: url)
                defer { try? FileManager.default.removeItem(at: tmpFile) }
                if let http = response as? HTTPURLResponse, !(200...299).contains(http.statusCode) {
                    throw NSError(domain: "TranslationDemo", code: http.statusCode, userInfo: [
                        NSLocalizedDescriptionKey: "HTTP \(http.statusCode) downloading \(fileSpec.name)"
                    ])
                }
                let destFile = stg.appendingPathComponent(fileSpec.name)
                try await Task.detached(priority: .utility) {
                    try gunzipFile(from: tmpFile, to: destFile)
                }.value
                expectedDigests[fileSpec.name] = digest
                downloadProgress[hex] = Double(index + 1) / totalFiles
            }
            try Task.checkCancellation()
            _ = try store.commit(content: keyData, fromStaging: stg, expectedFileSha256: expectedDigests)
            staging = nil
            syncInstalledSets()
            try await engine.updateInventoryAsync(catalogData, installed: store.installations())
            statusMessage = "Installed \(spec.pairTitle)"
            await refreshRouteState()
        } catch is CancellationError {
            if let staging { try? FileManager.default.removeItem(at: staging) }
            statusMessage = "Cancelled download"
        } catch {
            if let staging { try? FileManager.default.removeItem(at: staging) }
            errorBanner = "Download failed (\(spec.pairTitle)): \(error.localizedDescription)"
        }
    }

    func deleteModel(hex: String) async {
        guard let keyData = hexToData(hex), let store, let engine else { return }
        do {
            try store.remove(content: keyData)
            syncInstalledSets()
            try await engine.updateInventoryAsync(catalogData, installed: store.installations())
            let rel = try await engine.unload(keyData)
            if rel != .deferred {
                _ = try store.reclaimUnused()
            }
            statusMessage = "Removed offline model"
            await refreshRouteState()
        } catch {
            errorBanner = "Delete failed: \(error.localizedDescription)"
        }
    }

    func handleMemoryWarning() async {
        guard let engine else { return }
        let res = try? await engine.handleMemoryPressure(.critical)
        if res?.deferred == 0 {
            _ = try? store?.reclaimUnused()
        }
    }

    func reclaimCache() async {
        guard let engine else { return }
        do {
            let trimmed = try await engine.handleMemoryPressure(.critical)
            let swept = trimmed.deferred == 0 ? (try store?.reclaimUnused() ?? 0) : 0
            statusMessage = "Freed cache (deferred: \(trimmed.deferred), swept dirs: \(swept))"
        } catch {
            errorBanner = error.localizedDescription
        }
    }
}

// MARK: - Design Tokens

private enum AppTheme {
    static let ink = Color(red: 0.059, green: 0.090, blue: 0.165)
    static let muted = Color(red: 0.392, green: 0.455, blue: 0.545)
    static let canvas = Color(red: 0.949, green: 0.961, blue: 0.980)
    static let cardBorder = Color(red: 0.902, green: 0.925, blue: 0.961)
    static let cobalt = Color(red: 0.145, green: 0.388, blue: 0.922)
    static let cobaltDeep = Color(red: 0.118, green: 0.227, blue: 0.541)
    static let cobaltSoft = Color(red: 0.933, green: 0.957, blue: 1.0)
    static let outputSurface = Color(red: 0.965, green: 0.976, blue: 1.0)
    static let outputBorder = Color(red: 0.827, green: 0.890, blue: 1.0)
    static let emerald = Color(red: 0.020, green: 0.588, blue: 0.412)
    static let emeraldSoft = Color(red: 0.925, green: 0.992, blue: 0.961)
    static let indigo = Color(red: 0.263, green: 0.220, blue: 0.792)
    static let indigoSoft = Color(red: 0.933, green: 0.949, blue: 1.0)
    static let amber = Color(red: 0.706, green: 0.325, blue: 0.035)
    static let amberSoft = Color(red: 1.0, green: 0.984, blue: 0.922)
    static let rose = Color(red: 0.863, green: 0.149, blue: 0.149)
    static let roseSoft = Color(red: 0.996, green: 0.949, blue: 0.949)
}

// MARK: - Tab 1: Translate

private struct TranslateTabView: View {
    @ObservedObject var app: TranslationAppModel
    @State private var copied = false

    private var isPivotRoute: Bool { app.routeBadge.contains("Pivot") }
    private var isRouteReady: Bool { app.missingKeys.isEmpty && app.repairKeys.isEmpty && !app.routeBadge.isEmpty }

    var body: some View {
        NavigationStack {
            ScrollView {
                VStack(spacing: 16) {
                    languageCapsule
                    if !app.missingKeys.isEmpty || !app.repairKeys.isEmpty {
                        missingModelsCard
                    }
                    inputCard
                    if !app.outputText.isEmpty {
                        outputCard
                    }
                    if !app.errorBanner.isEmpty {
                        HStack(spacing: 8) {
                            Image(systemName: "exclamationmark.circle.fill")
                                .foregroundStyle(AppTheme.rose)
                            Text(app.errorBanner)
                                .font(.footnote)
                                .foregroundStyle(AppTheme.rose)
                        }
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .padding(12)
                        .background(AppTheme.roseSoft, in: RoundedRectangle(cornerRadius: 14, style: .continuous))
                    }
                    if !app.statusMessage.isEmpty {
                        Text(app.statusMessage)
                            .font(.footnote)
                            .foregroundStyle(.secondary)
                            .frame(maxWidth: .infinity, alignment: .leading)
                            .padding(.horizontal, 6)
                    }
                }
                .padding(.horizontal, 16)
                .padding(.top, 8)
                .padding(.bottom, 24)
            }
            .scrollIndicators(.hidden)
            .background(AppTheme.canvas.ignoresSafeArea())
            .navigationTitle("Translate")
            .toolbar {
                #if os(iOS)
                ToolbarItem(placement: .topBarTrailing) {
                    statusHeaderPill
                }
                #else
                ToolbarItem(placement: .automatic) {
                    statusHeaderPill
                }
                #endif
            }
            #if os(macOS)
            .onChange(of: app.sourceLang) { Task { await app.refreshRouteState() } }
            .onChange(of: app.targetLang) { Task { await app.refreshRouteState() } }
            #else
            .onChange(of: app.sourceLang) { _ in Task { await app.refreshRouteState() } }
            .onChange(of: app.targetLang) { _ in Task { await app.refreshRouteState() } }
            #endif
        }
    }

    private var statusHeaderPill: some View {
        HStack(spacing: 6) {
            Circle()
                .fill(app.installedHex.isEmpty ? AppTheme.cobalt : AppTheme.emerald)
                .frame(width: 7, height: 7)
            Text(app.installedHex.isEmpty ? "On-Device" : "\(app.installedHex.count) Offline")
                .font(.caption.weight(.medium))
                .foregroundStyle(.primary)
        }
        .padding(.horizontal, 10)
        .padding(.vertical, 5)
        .background(.white, in: Capsule())
        .overlay(Capsule().stroke(AppTheme.cardBorder, lineWidth: 1))
    }

    private var languageCapsule: some View {
        HStack(spacing: 6) {
            languageDropdown(selection: $app.sourceLang)

            Button {
                withAnimation(.snappy(duration: 0.2)) {
                    app.swapLanguages()
                }
            } label: {
                Image(systemName: "arrow.left.arrow.right")
                    .font(.subheadline.weight(.semibold))
                    .foregroundStyle(AppTheme.cobalt)
                    .frame(width: 38, height: 38)
                    .background(AppTheme.cobaltSoft, in: Circle())
            }
            .buttonStyle(.plain)

            languageDropdown(selection: $app.targetLang)
        }
        .padding(.horizontal, 8)
        .padding(.vertical, 6)
        .background(.white, in: Capsule())
        .overlay(Capsule().stroke(AppTheme.cardBorder, lineWidth: 1))
        .shadow(color: Color.black.opacity(0.045), radius: 12, x: 0, y: 4)
    }

    private func languageDropdown(selection: Binding<String>) -> some View {
        Menu {
            ForEach(LanguageCatalog.featured) { lang in
                Button {
                    selection.wrappedValue = lang.code
                } label: {
                    if selection.wrappedValue == lang.code {
                        Label("\(lang.name) (\(lang.code))", systemImage: "checkmark")
                    } else {
                        Text("\(lang.name) (\(lang.code))")
                    }
                }
            }
        } label: {
            HStack(spacing: 6) {
                Text(LanguageCatalog.displayName(selection.wrappedValue))
                    .font(.system(size: 15, weight: .semibold))
                    .foregroundStyle(AppTheme.ink)
                    .lineLimit(1)
                Image(systemName: "chevron.down")
                    .font(.system(size: 10.5, weight: .bold))
                    .foregroundStyle(AppTheme.muted)
            }
            .frame(maxWidth: .infinity)
            .padding(.vertical, 9)
            .padding(.horizontal, 12)
            .background(Color.black.opacity(0.025), in: Capsule())
            .contentShape(Capsule())
        }
        #if os(macOS)
        .menuStyle(.borderlessButton)
        .menuIndicator(.hidden)
        #endif
        .frame(maxWidth: .infinity)
    }

    private var missingModelsCard: some View {
        let count = app.repairKeys.isEmpty ? app.missingKeys.count : app.repairKeys.count
        let isRepair = !app.repairKeys.isEmpty
        return VStack(alignment: .leading, spacing: 14) {
            HStack(spacing: 12) {
                Image(systemName: isRepair ? "arrow.clockwise" : "arrow.down.circle")
                    .font(.title3.weight(.semibold))
                    .foregroundStyle(.white)
                    .frame(width: 40, height: 40)
                    .background(isRepair ? Color.orange : AppTheme.cobalt,
                                in: RoundedRectangle(cornerRadius: 12, style: .continuous))
                VStack(alignment: .leading, spacing: 2) {
                    Text(isRepair ? "Offline Pack Needs Repair" : "Offline Pack Required")
                        .font(.subheadline.weight(.semibold))
                        .foregroundStyle(.primary)
                    Text(isRepair
                         ? "\(count) pack damaged · Re-download to restore"
                         : "\(count) \(count > 1 ? "packs (via English)" : "pack") · \(ByteCountFormatter.string(fromByteCount: Int64(app.missingTotalBytes), countStyle: .file))")
                        .font(.caption)
                        .foregroundStyle(.secondary)
                }
                Spacer()
            }

            if app.isDownloadingMissing {
                let keys = isRepair ? app.repairKeys : app.missingKeys
                let vals = keys.compactMap { app.downloadProgress[$0] }
                let avg = vals.isEmpty ? 0 : vals.reduce(0, +) / Double(vals.count)
                VStack(spacing: 6) {
                    ProgressView(value: avg)
                        .tint(AppTheme.cobalt)
                    HStack {
                        Text("Downloading & verifying (\(Int(avg * 100))%)…")
                            .font(.caption)
                            .foregroundStyle(AppTheme.cobalt)
                        Spacer()
                        Button("Cancel") {
                            for k in keys { app.cancelDownload(hex: k) }
                        }
                        .font(.caption.weight(.semibold))
                        .foregroundStyle(AppTheme.rose)
                    }
                }
            } else {
                Button {
                    app.downloadMissingAndTranslate()
                } label: {
                    Text(isRepair ? "Repair & Translate" : "Download & Translate")
                        .font(.subheadline.weight(.semibold))
                        .foregroundStyle(.white)
                        .frame(maxWidth: .infinity)
                        .padding(.vertical, 12)
                        .background(isRepair ? Color.orange : AppTheme.cobalt, in: Capsule())
                }
                .buttonStyle(.plain)
            }
        }
        .padding(16)
        .background(
            LinearGradient(
                colors: [Color(red: 0.941, green: 0.965, blue: 1.0), Color(red: 0.902, green: 0.941, blue: 1.0)],
                startPoint: .topLeading,
                endPoint: .bottomTrailing
            ),
            in: RoundedRectangle(cornerRadius: 20, style: .continuous)
        )
        .overlay(
            RoundedRectangle(cornerRadius: 20, style: .continuous)
                .stroke(Color(red: 0.812, green: 0.878, blue: 1.0), lineWidth: 1)
        )
    }

    private var inputCard: some View {
        VStack(alignment: .leading, spacing: 12) {
            HStack(spacing: 8) {
                Text(LanguageCatalog.displayName(app.sourceLang))
                    .font(.subheadline.weight(.medium))
                    .foregroundStyle(.secondary)
                Text(app.sourceLang.uppercased())
                    .font(.caption2.weight(.bold))
                    .foregroundStyle(AppTheme.cobalt)
                    .padding(.horizontal, 6)
                    .padding(.vertical, 2)
                    .background(AppTheme.cobaltSoft, in: RoundedRectangle(cornerRadius: 6, style: .continuous))
                Spacer()
                if let sample = LanguageCatalog.samplePhrases[app.sourceLang] {
                    Button("Sample") {
                        app.inputText = sample
                        copied = false
                    }
                    .font(.caption.weight(.medium))
                    .foregroundStyle(.secondary)
                    .padding(.horizontal, 10)
                    .padding(.vertical, 5)
                    .background(Color.gray.opacity(0.14), in: Capsule())
                    .buttonStyle(.plain)
                }
                if !app.inputText.isEmpty {
                    Button {
                        app.inputText = ""
                        app.outputText = ""
                        app.latencyBadge = ""
                        copied = false
                    } label: {
                        Image(systemName: "xmark")
                            .font(.caption2.weight(.bold))
                            .foregroundStyle(.secondary)
                            .frame(width: 26, height: 26)
                            .background(Color.gray.opacity(0.14), in: Circle())
                    }
                    .buttonStyle(.plain)
                }
            }

            TextEditor(text: $app.inputText)
                .frame(minHeight: 112)
                .scrollContentBackground(.hidden)
                .font(.system(size: 19))

            Divider().overlay(AppTheme.cardBorder)

            HStack {
                HStack(spacing: 6) {
                    Circle()
                        .fill(isRouteReady ? (isPivotRoute ? AppTheme.indigo : AppTheme.emerald) : AppTheme.amber)
                        .frame(width: 7, height: 7)
                    Text(isRouteReady
                         ? (isPivotRoute ? "Pivot · Offline" : "Direct · Offline")
                         : (app.missingKeys.isEmpty ? "Preparing…" : "Download required"))
                        .font(.caption.weight(.medium))
                        .foregroundStyle(isRouteReady ? (isPivotRoute ? AppTheme.indigo : AppTheme.emerald) : AppTheme.amber)
                }
                .padding(.horizontal, 10)
                .padding(.vertical, 5)
                .background(isRouteReady ? (isPivotRoute ? AppTheme.indigoSoft : AppTheme.emeraldSoft) : AppTheme.amberSoft,
                            in: Capsule())

                Spacer()

                if app.isTranslating {
                    Button {
                        app.cancelTranslation()
                    } label: {
                        Text("Stop")
                            .font(.subheadline.weight(.semibold))
                            .foregroundStyle(.white)
                            .padding(.horizontal, 22)
                            .padding(.vertical, 10)
                            .background(AppTheme.rose, in: Capsule())
                    }
                    .buttonStyle(.plain)
                } else {
                    let enabled = app.isReady && app.missingKeys.isEmpty && app.repairKeys.isEmpty
                        && !app.inputText.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
                    Button {
                        app.translate()
                    } label: {
                        Text("Translate")
                            .font(.subheadline.weight(.semibold))
                            .foregroundStyle(.white)
                            .padding(.horizontal, 22)
                            .padding(.vertical, 10)
                            .background(enabled ? AppTheme.cobalt : AppTheme.cobalt.opacity(0.4), in: Capsule())
                            .shadow(color: enabled ? AppTheme.cobalt.opacity(0.28) : .clear, radius: 8, x: 0, y: 3)
                    }
                    .buttonStyle(.plain)
                    .disabled(!enabled)
                }
            }
        }
        .padding(18)
        .background(.white, in: RoundedRectangle(cornerRadius: 22, style: .continuous))
        .overlay(RoundedRectangle(cornerRadius: 22, style: .continuous).stroke(AppTheme.cardBorder, lineWidth: 1))
        .shadow(color: Color.black.opacity(0.045), radius: 14, x: 0, y: 4)
    }

    private var outputCard: some View {
        VStack(alignment: .leading, spacing: 12) {
            HStack(spacing: 8) {
                Text(LanguageCatalog.displayName(app.targetLang))
                    .font(.subheadline.weight(.bold))
                    .foregroundStyle(AppTheme.cobalt)
                if !app.latencyBadge.isEmpty {
                    Text(app.latencyBadge)
                        .font(.caption2.weight(.semibold).monospacedDigit())
                        .foregroundStyle(AppTheme.cobalt)
                        .padding(.horizontal, 8)
                        .padding(.vertical, 3)
                        .background(AppTheme.cobaltSoft, in: Capsule())
                }
                Spacer()
                Button {
                    #if canImport(UIKit)
                    UIPasteboard.general.string = app.outputText
                    #elseif canImport(AppKit)
                    NSPasteboard.general.clearContents()
                    NSPasteboard.general.setString(app.outputText, forType: .string)
                    #endif
                    copied = true
                    Task {
                        try? await Task.sleep(for: .seconds(1.5))
                        copied = false
                    }
                } label: {
                    Label(copied ? "Copied" : "Copy", systemImage: copied ? "checkmark.circle.fill" : "doc.on.doc")
                        .font(.caption.weight(.semibold))
                        .foregroundStyle(copied ? AppTheme.emerald : AppTheme.cobalt)
                        .padding(.horizontal, 10)
                        .padding(.vertical, 5)
                        .background(copied ? AppTheme.emeraldSoft : AppTheme.cobaltSoft, in: Capsule())
                }
                .buttonStyle(.plain)
            }
            Text(app.outputText)
                .font(.system(size: 20, weight: .medium))
                .lineSpacing(6)
                .textSelection(.enabled)
                .frame(maxWidth: .infinity, alignment: .leading)
        }
        .padding(18)
        .background(AppTheme.outputSurface, in: RoundedRectangle(cornerRadius: 22, style: .continuous))
        .overlay(RoundedRectangle(cornerRadius: 22, style: .continuous).stroke(AppTheme.outputBorder, lineWidth: 1))
        .shadow(color: AppTheme.cobalt.opacity(0.08), radius: 14, x: 0, y: 4)
    }
}

// MARK: - Tab 2: Models / Downloads

private struct ModelsTabView: View {
    @ObservedObject var app: TranslationAppModel
    @State private var query = ""
    @State private var onlyInstalled = false

    private var filteredModels: [DownloadModelSpec] {
        app.models.filter { m in
            if onlyInstalled && !app.installedHex.contains(m.content) && !app.corruptHex.contains(m.content) {
                return false
            }
            if query.isEmpty { return true }
            let q = query.lowercased()
            return m.source.lowercased().contains(q)
                || m.target.lowercased().contains(q)
                || m.pairTitle.lowercased().contains(q)
        }
    }

    var body: some View {
        NavigationStack {
            ScrollView {
                LazyVStack(spacing: 12) {
                    storageHeroCard

                    Picker("Filter", selection: $onlyInstalled) {
                        Text("All Packs (\(app.models.count))").tag(false)
                        Text("Downloaded (\(app.installedHex.count))").tag(true)
                    }
                    .pickerStyle(.segmented)
                    .padding(.vertical, 2)

                    if filteredModels.isEmpty {
                        VStack(spacing: 10) {
                            Image(systemName: "arrow.down.circle")
                                .font(.title)
                                .foregroundStyle(AppTheme.cobalt)
                                .frame(width: 56, height: 56)
                                .background(AppTheme.cobaltSoft, in: Circle())
                            Text(onlyInstalled ? "No offline packs yet" : "No matching languages")
                                .font(.headline)
                                .foregroundStyle(.primary)
                            Text(onlyInstalled
                                 ? "Switch to All Packs to download languages for offline translation."
                                 : "Try searching by language name or code such as zh, ja, or es.")
                                .font(.footnote)
                                .foregroundStyle(.secondary)
                                .multilineTextAlignment(.center)
                                .padding(.horizontal, 24)
                        }
                        .frame(maxWidth: .infinity)
                        .padding(.vertical, 48)
                    } else {
                        ForEach(filteredModels) { model in
                            modelCard(model)
                        }
                    }
                }
                .padding(.horizontal, 16)
                .padding(.top, 8)
                .padding(.bottom, 24)
            }
            .scrollIndicators(.hidden)
            .background(AppTheme.canvas.ignoresSafeArea())
            .searchable(text: $query, prompt: "Search language (e.g. 中文, ja, es)")
            .navigationTitle("Offline Models")
        }
    }

    private var storageHeroCard: some View {
        VStack(alignment: .leading, spacing: 14) {
            HStack {
                Text("ON-DEVICE STORAGE")
                    .font(.caption2.weight(.bold))
                    .tracking(0.8)
                    .foregroundStyle(.white.opacity(0.78))
                Spacer()
                Button {
                    Task { await app.reclaimCache() }
                } label: {
                    Label("Free Cache", systemImage: "sparkles")
                        .font(.caption.weight(.semibold))
                        .foregroundStyle(.white)
                        .padding(.horizontal, 11)
                        .padding(.vertical, 6)
                        .background(.white.opacity(0.18), in: Capsule())
                }
                .buttonStyle(.plain)
            }

            HStack(alignment: .lastTextBaseline) {
                HStack(alignment: .lastTextBaseline, spacing: 6) {
                    Text("\(app.installedHex.count)")
                        .font(.system(size: 32, weight: .bold, design: .rounded))
                        .foregroundStyle(.white)
                    Text("/ \(app.models.count) packs")
                        .font(.subheadline)
                        .foregroundStyle(.white.opacity(0.82))
                }
                Spacer()
                Text(ByteCountFormatter.string(fromByteCount: Int64(app.installedTotalBytes), countStyle: .file))
                    .font(.subheadline.weight(.semibold).monospacedDigit())
                    .foregroundStyle(.white)
                    .padding(.horizontal, 12)
                    .padding(.vertical, 6)
                    .background(.white.opacity(0.16), in: Capsule())
            }
        }
        .padding(18)
        .background(
            LinearGradient(
                colors: [AppTheme.cobaltDeep, AppTheme.cobalt, Color(red: 0.231, green: 0.510, blue: 0.965)],
                startPoint: .topLeading,
                endPoint: .bottomTrailing
            ),
            in: RoundedRectangle(cornerRadius: 22, style: .continuous)
        )
        .shadow(color: AppTheme.cobalt.opacity(0.28), radius: 16, x: 0, y: 6)
    }

    private func modelCard(_ model: DownloadModelSpec) -> some View {
        let isInstalled = app.installedHex.contains(model.content)
        let isCorrupt = app.corruptHex.contains(model.content)
        let progress = app.downloadProgress[model.content]

        return HStack(spacing: 12) {
            // Language monogram tile
            Group {
                if isInstalled {
                    Image(systemName: "checkmark.circle.fill")
                        .font(.title3)
                        .foregroundStyle(AppTheme.emerald)
                } else {
                    VStack(spacing: 1) {
                        Text(model.source.uppercased())
                            .font(.caption2.weight(.bold))
                            .foregroundStyle(AppTheme.cobalt)
                        Text(model.target.uppercased())
                            .font(.system(size: 10, weight: .medium))
                            .foregroundStyle(.secondary)
                    }
                }
            }
            .frame(width: 42, height: 42)
            .background(isInstalled ? AppTheme.emeraldSoft : AppTheme.cobaltSoft,
                        in: RoundedRectangle(cornerRadius: 13, style: .continuous))

            VStack(alignment: .leading, spacing: 4) {
                Text(model.pairTitle)
                    .font(.subheadline.weight(.semibold))
                    .foregroundStyle(.primary)
                    .lineLimit(1)
                HStack(spacing: 5) {
                    Text("\(model.sizeText) · \(model.architecture)")
                        .foregroundStyle(.secondary)
                    if let progress {
                        Text("\(Int(progress * 100))%")
                            .fontWeight(.semibold)
                            .foregroundStyle(AppTheme.cobalt)
                    } else if isCorrupt {
                        Text("Repair")
                            .fontWeight(.semibold)
                            .foregroundStyle(AppTheme.amber)
                    } else if isInstalled {
                        Text("Installed")
                            .fontWeight(.semibold)
                            .foregroundStyle(AppTheme.emerald)
                    }
                }
                .font(.caption)
                if let progress {
                    ProgressView(value: progress)
                        .tint(AppTheme.cobalt)
                }
            }

            Spacer(minLength: 8)

            if progress != nil {
                Button {
                    app.cancelDownload(hex: model.content)
                } label: {
                    Image(systemName: "xmark")
                        .font(.caption.weight(.bold))
                        .foregroundStyle(AppTheme.rose)
                        .frame(width: 34, height: 34)
                        .background(AppTheme.roseSoft, in: Circle())
                }
                .buttonStyle(.plain)
            } else if isCorrupt {
                Button("Repair") {
                    app.startDownload(hex: model.content)
                }
                .font(.caption.weight(.bold))
                .foregroundStyle(AppTheme.amber)
                .padding(.horizontal, 14)
                .padding(.vertical, 8)
                .background(AppTheme.amberSoft, in: Capsule())
                .buttonStyle(.plain)
            } else if isInstalled {
                Button {
                    Task { await app.deleteModel(hex: model.content) }
                } label: {
                    Image(systemName: "trash")
                        .font(.subheadline.weight(.medium))
                        .foregroundStyle(AppTheme.rose)
                        .frame(width: 34, height: 34)
                        .background(AppTheme.roseSoft, in: Circle())
                }
                .buttonStyle(.plain)
            } else {
                Button("Get") {
                    app.startDownload(hex: model.content)
                }
                .font(.caption.weight(.bold))
                .foregroundStyle(AppTheme.cobalt)
                .padding(.horizontal, 18)
                .padding(.vertical, 8)
                .background(AppTheme.cobaltSoft, in: Capsule())
                .buttonStyle(.plain)
            }
        }
        .padding(14)
        .background(.white, in: RoundedRectangle(cornerRadius: 18, style: .continuous))
        .overlay(RoundedRectangle(cornerRadius: 18, style: .continuous).stroke(AppTheme.cardBorder, lineWidth: 1))
        .shadow(color: Color.black.opacity(0.035), radius: 8, x: 0, y: 2)
    }
}

private extension Duration {
    var asMilliseconds: Double {
        let c = components
        return Double(c.seconds) * 1000.0 + Double(c.attoseconds) / 1e15
    }
}
