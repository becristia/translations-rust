import java.io.File
import kotlinx.coroutines.*
import org.translationsrust.*

private object Probe {
    external fun roundTrip(bytes: ByteArray): ByteArray
}

private suspend fun fails(status: Int, index: Int = -1, action: suspend () -> Unit) {
    val e = runCatching { action() }.exceptionOrNull()
    check(e is TranslationException && e.status == status && e.inputIndex == index) { e.toString() }
    check(!e.message.isNullOrBlank() && !e.message!!.startsWith("Translation failed")) { e.message ?: "" }
}

private const val first = "Hola, mundo."
private const val second = "Esta es una prueba de traducción."

fun main() = runBlocking {
    val models = File("references/models")
    val path = models.resolve("es-en").path
    fails(1) { Model.fromDir("bad\u0000path") }
    fails(1) { Model.fromBytes(byteArrayOf(), byteArrayOf(), byteArrayOf()) }
    val utf8 = "a\u0000🌍中文".encodeToByteArray()
    check(Probe.roundTrip(utf8).contentEquals(utf8))
    check(Probe.roundTrip(byteArrayOf()).isEmpty())
    val model = Model.fromDir(path)
    val one = model.translator()
    val two = model.translator()
    model.close()
    model.close()
    check(runCatching { model.translator() }.exceptionOrNull() is IllegalStateException)
    one.use {
        two.use {
            check(one.translate(first) == "Hi, world.")
            check(one.translate("Hola, 🌍.\u0000") == "Hello, 🌍. snitting")
            check(one.translateBatch(listOf(first, "", second)) ==
                listOf("Hi, world.", "", "This is a translation test."))
            check(one.translateBatch(emptyList()).isEmpty())
            check(one.translateBatch(List(4096) { "" }) == List(4096) { "" })
            fails(7) { one.translateBatch(List(4097) { "" }) }
            fails(7, 1) { one.translateBatch(listOf(first, "a".repeat(1048576))) }
            fails(1) { one.translate("\uD800") }
            check(one.translate("__source__ hola __target__") == "snattling it snattling")
            fails(8) { one.translate("__source__ __source__") }
            fails(8, 1) { one.translateBatch(listOf("", "__source__ __target__ __target__")) }
            check(one.translate(first) == "Hi, world.")
            val parallel = listOf(one, two).map { t -> async { t.translate(first) } }
            check(parallel.awaitAll() == listOf("Hi, world.", "Hi, world."))
            // Holding a long request in JNI makes busy detection and cancellation observable.
            val longInput = "la ".repeat(10000)
            repeat(3) {
                val running = async { one.translate(longInput) }
                delay(30)
                check(running.isActive)
                fails(10) { one.translate(first) }
                running.cancelAndJoin()
                check(running.isCancelled)
                check(one.translate(first) == "Hi, world.")
            }
            val running = async { two.translate(longInput) }
            delay(30)
            check(running.isActive)
            two.close()
            running.cancelAndJoin()
        }
    }
    one.close()
    check(runCatching { one.translate(first) }.exceptionOrNull() is IllegalStateException)
    for ((pair, tag) in listOf("es-en" to "esen", "en-zh" to "enzh")) {
        val dir = models.resolve(pair)
        fun bytes(name: String) = dir.resolve(name).readBytes()
        val weights = bytes("model.$tag.intgemm.alphas.bin")
        val split = pair == "en-zh"
        val source = bytes((if (split) "src" else "") + "vocab.$tag.spm")
        val target = if (split) bytes("trgvocab.$tag.spm") else null
        val fromBytes = Model.fromBytes(weights, bytes("lex.50.50.$tag.s2t.bin"), source, target)
        weights.fill(0)
        fromBytes.use { it.translator() }.use { session ->
            if (split) check(session.translate("Hello, world.") == "你好,世界。")
            else check(session.translate(first) == "Hi, world.")
        }
    }
    Translator.fromDir(models.resolve("zh-en-android").path).use {
        check(it.translate("你好，世界。") == "Hello, the world.")
    }
    Translator.fromDir(models.resolve("zh-en-desktop").path).use {
        check(it.translate("你好，世界。") == "Hello, world.")
    }
    val catalogFile = File("target/engine-swift/mobile.bin")
    val zhDir = File("references/compat/models/zh-en--cjk_retrain_base-memory_cNY_yaJCStGwnTeXgW8A5w")
    val jaDir = File("references/compat/models/en-ja--llmaat_finetune10M_qe8_f2_ApiGGQIwTKuF9i_k3n9Q2Q")
    if (catalogFile.isFile && zhDir.isDirectory && jaDir.isDirectory) {
        val catalogBytes = catalogFile.readBytes()
        for (storage in listOf(TranslationEngine.Storage.OWNED, TranslationEngine.Storage.MAPPED_IMMUTABLE)) {
            TranslationEngine.open(catalogBytes, emptyList(), storage = storage, capacity = 2, parallelism = 1).use { engine ->
                val needs = runCatching { engine.resolve("zh-Hans", "ja") }.exceptionOrNull() as? EngineError
                check(needs != null && needs.code == 26 && needs.missing.size == 2) { needs.toString() }
                val installs = listOf(
                    TranslationEngine.Installation(needs.missing[0], zhDir.absolutePath, 1L),
                    TranslationEngine.Installation(needs.missing[1], jaDir.absolutePath, 1L)
                )
                engine.updateInventory(catalogBytes, installs)
                val inv = engine.listInventory()
                check(inv.models.size == 117 && inv.languages.size == 3245)
                engine.resolve("zh-Hans", "ja-Jpan-JP").use { plan ->
                    check(plan.route == TranslationPlan.Route.PIVOT && plan.legs.size == 2)
                    engine.setIdleCacheBytes(0L)
                    check(engine.preload(plan) == listOf(TranslationEngine.Preload.SKIPPED, TranslationEngine.Preload.SKIPPED))
                    engine.setIdleCacheBytes(null)
                    check(engine.preload(plan) == listOf(TranslationEngine.Preload.LOADED, TranslationEngine.Preload.LOADED))
                    check(engine.preload(plan) == listOf(TranslationEngine.Preload.RESIDENT, TranslationEngine.Preload.RESIDENT))
                    val row = engine.translate("明天见。后天好吗？", plan)
                    check(row.status == EngineRow.Status.COMPLETE && row.text == "また明日ね。翌日、いい?")
                    val detailed = engine.translateBatchDetailed(
                        listOf("明天见。后天好吗？", "\uD800", "a".repeat(1_048_577)),
                        plan
                    )
                    check(detailed.size == 3)
                    check(detailed[0].status == EngineRow.Status.COMPLETE && detailed[0].text == row.text)
                    check(detailed[1].status == EngineRow.Status.FAILED && detailed[1].error?.code == 23)
                    check(detailed[2].status == EngineRow.Status.FAILED && detailed[2].error?.code == 7)
                    val stats = engine.memoryStats()
                    check(stats.loads == 2L && stats.resident == 2L)
                    check((stats.mappedBytes > 0L) == (storage == TranslationEngine.Storage.MAPPED_IMMUTABLE))
                    check(engine.unload(needs.missing[0]) == TranslationEngine.Release.RELEASED)
                    val trimmed = engine.trimMemory(0L)
                    check(trimmed.released > 0L && trimmed.deferred == 0L)
                }
                engine.closeAndWait()
            }
        }
        // Auto-budget + updateCosts + corrupt quarantine round trip via Android JNI.
        TranslationEngine.open(
            catalogBytes,
            emptyList(),
            storage = TranslationEngine.Storage.OWNED,
            capacity = 1,
            budget = TranslationEngine.Budget(limit = 512L shl 20, autoEstimate = true)
        ).use { auto ->
            val needs = runCatching { auto.resolve("zh", "ja") }.exceptionOrNull() as? EngineError
            check(needs != null && needs.code == 26 && needs.missing.size == 2)
            val installs = listOf(
                TranslationEngine.Installation(needs.missing[0], zhDir.absolutePath, 1L),
                TranslationEngine.Installation(needs.missing[1], jaDir.absolutePath, 1L)
            )
            auto.updateInventory(catalogBytes, installs)
            auto.resolve("zh", "ja").use { it.legs.size }
            auto.updateCosts(needs.missing.map { TranslationEngine.Estimate(it, 40L, 100L, 5L) })
            auto.setMemoryLimit(140L)
            auto.resolve("zh", "ja").use { check(it.legs.size == 2) }
            auto.invalidateCorrupt(needs.missing[0])
            val corrupt = runCatching { auto.resolve("zh", "ja") }.exceptionOrNull() as? EngineError
            check(corrupt != null && corrupt.code == 19 && corrupt.repair.size == 1)
            auto.closeAndWait()
        }
        // MobileProfile preset + convenience translate + Android onTrimMemory handler.
        TranslationEngine.open(
            catalogBytes,
            emptyList(),
            profile = TranslationEngine.MobileProfile.STANDARD
        ).use { profiled ->
            val needs = runCatching { profiled.resolve("zh", "ja") }.exceptionOrNull() as? EngineError
            check(needs != null && needs.code == 26 && needs.missing.size == 2)
            val installs = listOf(
                TranslationEngine.Installation(needs.missing[0], zhDir.absolutePath, 1L),
                TranslationEngine.Installation(needs.missing[1], jaDir.absolutePath, 1L)
            )
            profiled.updateInventory(catalogBytes, installs)
            val row = profiled.translate("明天见。后天好吗？", "zh-Hans", "ja-Jpan-JP")
            check(row.status == EngineRow.Status.COMPLETE && row.text == "また明日ね。翌日、いい?")
            check(profiled.memoryStats().resident == 2L)
            profiled.handleTrimMemory(20) // TRIM_MEMORY_UI_HIDDEN
            val critical = profiled.handleTrimMemory(15) // TRIM_MEMORY_RUNNING_CRITICAL
            check(critical.released > 0L && critical.deferred == 0L)
            check(profiled.memoryStats().resident == 0L)
            profiled.closeAndWait()

            // ModelStore: staging -> SHA-256 commit -> translate -> markCorrupt -> re-commit -> reclaimUnused
            val storeRoot = File(System.getProperty("java.io.tmpdir"), "translations-jvm-store-${System.nanoTime()}")
            try {
                val store = ModelStore(storeRoot)
                for (inst in installs) {
                    val stg = store.stagingDirectory(inst.content)
                    val digests = LinkedHashMap<String, ByteArray>()
                    File(inst.directory).listFiles()!!.filter { it.isFile && !it.name.startsWith(".") }.forEach { src ->
                        val dst = File(stg, src.name)
                        src.copyTo(dst, overwrite = true)
                        digests[src.name] = ModelStore.sha256(dst)
                    }
                    store.commit(inst.content, stg, digests)
                }
                TranslationEngine.open(
                    catalogBytes,
                    store.installations(),
                    profile = TranslationEngine.MobileProfile.STANDARD
                ).use { stored ->
                    val r = stored.translate("明天见。后天好吗？", "zh-Hans", "ja-Jpan-JP")
                    check(r.status == EngineRow.Status.COMPLETE && r.text == "また明日ね。翌日、いい?")
                    store.markCorrupt(listOf(needs.missing[0]))
                    stored.updateInventory(catalogBytes, store.installations())
                    val err = runCatching { stored.resolve("zh-Hans", "ja-Jpan-JP") }.exceptionOrNull() as? EngineError
                    check(err != null && err.code == 19)
                    val restg = store.stagingDirectory(needs.missing[0])
                    File(installs[0].directory).listFiles()!!.filter { it.isFile && !it.name.startsWith(".") }.forEach { src ->
                        src.copyTo(File(restg, src.name), overwrite = true)
                    }
                    val upgraded = store.commit(needs.missing[0], restg)
                    check(upgraded.generation > 2L)
                    stored.updateInventory(catalogBytes, store.installations())
                    val r2 = stored.translate("明天见。后天好吗？", "zh-Hans", "ja-Jpan-JP")
                    check(r2.text == "また明日ね。翌日、いい?")
                    stored.closeAndWait()
                }
                check(store.reclaimUnused() >= 1)
                val reopened = ModelStore(storeRoot, pruneStaleOnOpen = true)
                check(reopened.installations().size == 2)
            } finally {
                storeRoot.deleteRecursively()
            }
        }
        println("Android JNI TranslationEngine (Owned + Mapped + Profile + ModelStore + AutoBudget + Detailed + Corrupt) OK")
    }
    println("Mac JVM/JNI OK: 4 models, shared + split bytes, UTF-8/NUL, batches, errors, concurrency, cancel/retry, close")
}
