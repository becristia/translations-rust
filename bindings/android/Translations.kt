package org.translationsrust

import java.io.Closeable
import java.nio.charset.CharacterCodingException
import java.util.concurrent.Executors
import java.util.concurrent.atomic.AtomicInteger
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.ExecutorCoroutineDispatcher
import kotlinx.coroutines.NonCancellable
import kotlinx.coroutines.asCoroutineDispatcher
import kotlinx.coroutines.suspendCancellableCoroutine
import kotlinx.coroutines.withContext
import kotlin.coroutines.resume
import kotlin.coroutines.resumeWithException

private fun newDaemonDispatcher(prefix: String, threads: Int): ExecutorCoroutineDispatcher {
    val counter = AtomicInteger(1)
    val pool = Executors.newFixedThreadPool(threads.coerceAtLeast(1)) { runnable ->
        Thread(runnable, "$prefix-${counter.getAndIncrement()}").apply { isDaemon = true }
    }
    return pool.asCoroutineDispatcher()
}

private val legacyWorkers: ExecutorCoroutineDispatcher = newDaemonDispatcher(
    "translations-worker",
    (Runtime.getRuntime().availableProcessors() / 2).coerceIn(2, 4)
)

/** The status matches translations.h. A negative index means no specific input. */
class TranslationException(val status: Int, val inputIndex: Int = -1) : Exception(
    buildString {
        val reason = runCatching { Native.errorMessage(status) }.getOrElse { "status $status" }
        if (inputIndex >= 0) append("input[$inputIndex] ")
        append(reason)
        append(" (status ")
        append(status)
        append(')')
    }
)

/** Structured engine error matching TrFault and resolution repair/install payloads. */
class EngineError(
    val code: Int,
    val stage: Int = -1,
    val hop: Int = 0,
    val stop: Int = 0,
    val input: Int = -1,
    val segment: Int = -1,
    val width: Int = 0,
    val content: ByteArray? = null,
    missing: Array<ByteArray>? = null,
    repair: Array<ByteArray>? = null
) : Exception(
    buildString {
        val reason = runCatching { Native.errorMessage(code) }.getOrElse { "status $code" }
        append(reason)
        append(" (code ")
        append(code)
        if (hop > 0) {
            append(", hop ")
            append(hop)
        }
        if (input >= 0) {
            append(", input ")
            append(input)
        }
        append(')')
    }
) {
    val missing: List<ByteArray> = missing?.toList() ?: emptyList()
    val repair: List<ByteArray> = if (code == 19 && content != null) {
        val base = repair?.toList() ?: emptyList()
        listOf(content) + base.filter { !it.contentEquals(content) }
    } else {
        repair?.toList() ?: emptyList()
    }
}

// The bridge accepts UTF-8 bytes, never JNI modified UTF-8 strings.
private object Native {
    init { System.loadLibrary("translations_jni") }
    external fun errorMessage(status: Int): String
    external fun load(path: ByteArray): Long
    external fun loadBytes(weights: ByteArray, shortlist: ByteArray, source: ByteArray, target: ByteArray): Long
    external fun freeModel(model: Long)
    external fun createSession(model: Long): Long
    external fun freeSession(session: Long)
    external fun createCancel(): Long
    external fun cancel(token: Long)
    external fun freeCancel(token: Long)
    external fun translate(session: Long, token: Long, text: ByteArray): ByteArray
    external fun batch(session: Long, token: Long, texts: Array<ByteArray>): Array<ByteArray>

    external fun engineCreate(
        storage: Int, budgetMode: Int, limit: Long,
        estContents: Array<ByteArray>, estNums: LongArray,
        catalog: ByteArray,
        instContents: Array<ByteArray>, instDirs: Array<ByteArray>,
        instGens: LongArray, instHealths: IntArray
    ): Long
    external fun engineUpdateInventory(
        engine: Long, catalog: ByteArray,
        instContents: Array<ByteArray>, instDirs: Array<ByteArray>,
        instGens: LongArray, instHealths: IntArray
    )
    external fun engineUpdateCosts(engine: Long, estContents: Array<ByteArray>, estNums: LongArray)
    external fun engineSetMemoryLimit(engine: Long, limit: Long)
    external fun engineSetIdleCache(engine: Long, enabled: Boolean, bytes: Long)
    external fun engineSetMaxTasks(engine: Long, enabled: Boolean, limit: Int)
    external fun engineResolve(
        engine: Long, source: ByteArray, target: ByteArray,
        tier: Int, policy: Int, allowPivot: Boolean, mode: Int, format: Int,
        lock1: Array<ByteArray>?, lock2: Array<ByteArray>?
    ): Long
    external fun planView(plan: Long): Array<Any>
    external fun planFree(plan: Long)
    external fun enginePreload(engine: Long, plan: Long, cancel: Long): IntArray
    external fun engineTranslateBatch(
        engine: Long, plan: Long, cancel: Long,
        texts: Array<ByteArray>, declaredLens: IntArray, detailed: Boolean
    ): Array<Any>
    external fun engineUnload(engine: Long, content: ByteArray): Int
    external fun engineTrimMemory(engine: Long, target: Long): LongArray
    external fun engineInvalidate(engine: Long, keyOrNull: Array<ByteArray>?, content: ByteArray)
    external fun engineMemoryStats(engine: Long): LongArray
    external fun engineList(engine: Long): Array<Any>
    external fun engineClose(engine: Long)
    external fun engineCloseAndWait(engine: Long)
    external fun engineFree(engine: Long)
}

private fun String.utf8(index: Int = -1): ByteArray = try {
    encodeToByteArray(throwOnInvalidSequence = true)
} catch (_: CharacterCodingException) {
    throw TranslationException(1, index)
}

private fun String.engineUtf8(): ByteArray = try {
    encodeToByteArray(throwOnInvalidSequence = true)
} catch (_: CharacterCodingException) {
    throw EngineError(1)
}

private fun ByteArray.utf8String(): String = decodeToString(throwOnInvalidSequence = true)

/** A loaded model. Each translator keeps its own native reference. */
class Model private constructor(private var handle: Long) : Closeable {
    companion object {
        // A load result can be discarded on the return dispatch if the caller cancels.
        private suspend fun load(open: () -> Long): Model {
            var owned = 0L
            try {
                withContext(legacyWorkers) { owned = open() }
                return Model(owned).also { owned = 0L }
            } finally {
                if (owned != 0L) {
                    val toFree = owned
                    withContext(NonCancellable + legacyWorkers) { Native.freeModel(toFree) }
                }
            }
        }

        suspend fun fromDir(path: String): Model = load { Native.load(path.utf8()) }

        /** Omit target for a shared vocabulary. Do not mutate arrays until this call returns. */
        suspend fun fromBytes(
            weights: ByteArray, shortlist: ByteArray, source: ByteArray, target: ByteArray? = null
        ): Model = load {
            if (target != null && target.isEmpty()) throw TranslationException(1)
            Native.loadBytes(weights, shortlist, source, target ?: byteArrayOf())
        }
    }

    fun translator(): Translator = Translator(this)

    /** Offload session workspace allocation to a dedicated worker thread. */
    suspend fun openTranslator(): Translator = withContext(legacyWorkers) { Translator(this@Model) }

    @JvmSynthetic
    @Synchronized
    internal fun createSession(): Long {
        check(handle != 0L) { "Model closed" }
        return Native.createSession(handle)
    }

    @Synchronized
    override fun close() {
        if (handle != 0L) Native.freeModel(handle)
        handle = 0L
    }
}

/** One request at a time. Use separate sessions for concurrency. */
class Translator private constructor(private var handle: Long) : Closeable {
    internal constructor(model: Model) : this(model.createSession())

    companion object {
        suspend fun fromDir(path: String): Translator = withContext(legacyWorkers) {
            val model = Native.load(path.utf8())
            try {
                Translator(Native.createSession(model))
            } finally {
                Native.freeModel(model)
            }
        }
    }

    private var closed = false
    private var busy = false

    @Synchronized
    private fun acquire(): Long {
        check(!closed) { "Translator closed" }
        if (busy) throw TranslationException(10)
        busy = true
        return handle
    }

    @Synchronized
    private fun release() {
        busy = false
        if (closed) close()
    }

    /** Reject new requests immediately. Active native calls release the handle on exit. */
    @Synchronized
    override fun close() {
        closed = true
        if (!busy && handle != 0L) {
            Native.freeSession(handle)
            handle = 0L
        }
    }

    private suspend fun <T> request(work: (Long, Long) -> T): T = withContext(legacyWorkers) {
        suspendCancellableCoroutine { continuation ->
            val result = runCatching {
                val session = acquire()
                try {
                    val lock = Any()
                    val token = Native.createCancel()
                    var live = true
                    try {
                        // The cancellation handler may execute concurrently with JNI or after it exits.
                        continuation.invokeOnCancellation {
                            synchronized(lock) { if (live) Native.cancel(token) }
                        }
                        work(session, token)
                    } finally {
                        synchronized(lock) {
                            live = false
                            Native.freeCancel(token)
                        }
                    }
                } finally {
                    release()
                }
            }
            continuation.resumeWith(result)
        }
    }

    suspend fun translate(text: String): String = request { session, token ->
        if (text.length > 1_048_576) throw TranslationException(7)
        Native.translate(session, token, text.utf8()).utf8String()
    }

    suspend fun translateBatch(texts: List<String>): List<String> = request { session, token ->
        if (texts.size > 4096) throw TranslationException(7)
        var remaining = 1_048_576
        val encoded = Array(texts.size) { index ->
            val input = texts[index]
            if (input.length > remaining) throw TranslationException(7, index)
            val bytes = input.utf8(index)
            remaining -= bytes.size
            if (remaining < 0) throw TranslationException(7, index)
            bytes
        }
        Native.batch(session, token, encoded).map { it.utf8String() }
    }
}

/* ==================== Phase 2 TranslationEngine ==================== */

class TranslationPlan internal constructor(handle: Long) : Closeable {
    enum class Route(val raw: Int) { IDENTITY(0), DIRECT(1), PIVOT(2) }

    data class Leg(
        val key: TranslationEngine.ModelKey,
        val tier: TranslationEngine.Tier,
        val architecture: Int,
        val channel: Int,
        val adjustments: Int,
        val generation: Long
    )

    val route: Route
    val mode: TranslationEngine.Mode
    val format: TranslationEngine.Format
    val legs: List<Leg>
    val repair: List<ByteArray>

    private val lock = Any()
    private var raw: Long = handle
    private var active: Int = 0
    private var closed: Boolean = false

    init {
        try {
            val view = Native.planView(handle)
            val meta = view[0] as IntArray
            val legInts = view[1] as IntArray
            val legGens = view[2] as LongArray
            @Suppress("UNCHECKED_CAST")
            val legBytes = view[3] as Array<ByteArray>
            @Suppress("UNCHECKED_CAST")
            val repairArr = view[4] as Array<ByteArray>

            route = Route.values().firstOrNull { it.raw == meta[0] } ?: throw EngineError(11)
            mode = TranslationEngine.Mode.values().firstOrNull { it.raw == meta[1] } ?: throw EngineError(11)
            format = TranslationEngine.Format.values().firstOrNull { it.raw == meta[2] } ?: throw EngineError(11)
            val count = meta[3]
            legs = List(count) { i ->
                val key = TranslationEngine.ModelKey(
                    source = legBytes[i * 4 + 0].utf8String(),
                    target = legBytes[i * 4 + 1].utf8String(),
                    version = legBytes[i * 4 + 2].utf8String(),
                    content = legBytes[i * 4 + 3]
                )
                Leg(
                    key = key,
                    tier = TranslationEngine.Tier.values().firstOrNull { it.raw == legInts[i * 4 + 0] }
                        ?: TranslationEngine.Tier.AUTO,
                    architecture = legInts[i * 4 + 1],
                    channel = legInts[i * 4 + 2],
                    adjustments = legInts[i * 4 + 3],
                    generation = legGens[i]
                )
            }
            repair = repairArr.toList()
        } catch (t: Throwable) {
            raw = 0L
            closed = true
            Native.planFree(handle)
            throw t
        }
    }

    internal fun <T> useHandle(block: (Long) -> T): T {
        val h = synchronized(lock) {
            check(!closed && raw != 0L) { "TranslationPlan closed" }
            active += 1
            raw
        }
        try {
            return block(h)
        } finally {
            var toFree = 0L
            synchronized(lock) {
                active -= 1
                if (closed && active == 0 && raw != 0L) {
                    toFree = raw
                    raw = 0L
                }
            }
            if (toFree != 0L) Native.planFree(toFree)
        }
    }

    override fun close() {
        var toFree = 0L
        synchronized(lock) {
            closed = true
            if (active == 0 && raw != 0L) {
                toFree = raw
                raw = 0L
            }
        }
        if (toFree != 0L) Native.planFree(toFree)
    }
}

data class EngineRow(
    val status: Status,
    val text: String,
    val error: EngineError?,
    val firstStops: ByteArray,
    val secondStops: ByteArray,
    val skipped: IntArray,
    val rewrapped: Int
) {
    enum class Status(val raw: Int) { COMPLETE(0), PARTIAL(1), FAILED(2) }
}

private class BoundedExecutor(name: String, capacity: Int, parallelism: Int) : Closeable {
    private val counter = AtomicInteger(1)
    private val pool = Executors.newFixedThreadPool(parallelism.coerceAtLeast(1)) { r ->
        Thread(r, "translations-engine-$name-${counter.getAndIncrement()}").apply { isDaemon = true }
    }
    private val lock = Any()
    private var available = capacity

    suspend fun <T> run(body: (Long) -> T): T {
        val token = Native.createCancel()
        val acquired = synchronized(lock) {
            if (available > 0) {
                available -= 1
                true
            } else {
                false
            }
        }
        if (!acquired) {
            Native.freeCancel(token)
            throw EngineError(10)
        }
        return suspendCancellableCoroutine { continuation ->
            val stateLock = Any()
            var started = false
            var finished = false
            var tokenFreed = false
            var future: java.util.concurrent.Future<*>? = null

            fun freeTokenLocked() {
                if (!tokenFreed) {
                    tokenFreed = true
                    Native.freeCancel(token)
                }
            }

            fun releasePermit() {
                synchronized(lock) { available += 1 }
            }

            continuation.invokeOnCancellation {
                var cancelQueued = false
                synchronized(stateLock) {
                    if (!tokenFreed) Native.cancel(token)
                    if (!started && !finished) {
                        finished = true
                        cancelQueued = true
                        freeTokenLocked()
                    }
                }
                if (cancelQueued) {
                    future?.cancel(false)
                    releasePermit()
                }
            }

            try {
                future = pool.submit {
                    val shouldRun = synchronized(stateLock) {
                        if (finished) {
                            false
                        } else {
                            started = true
                            true
                        }
                    }
                    if (!shouldRun) return@submit
                    val result = runCatching {
                        if (!continuation.isActive) throw CancellationException()
                        body(token)
                    }
                    val shouldResume = synchronized(stateLock) {
                        freeTokenLocked()
                        if (finished) {
                            false
                        } else {
                            finished = true
                            true
                        }
                    }
                    releasePermit()
                    if (shouldResume) {
                        result.fold(
                            onSuccess = { continuation.resume(it) },
                            onFailure = { err ->
                                if (err is EngineError && err.code == 9) {
                                    continuation.resumeWithException(CancellationException())
                                } else {
                                    continuation.resumeWithException(err)
                                }
                            }
                        )
                    }
                }
            } catch (rejected: Throwable) {
                val shouldResume = synchronized(stateLock) {
                    freeTokenLocked()
                    if (finished) false else {
                        finished = true
                        true
                    }
                }
                if (shouldResume) {
                    releasePermit()
                    continuation.resumeWithException(rejected)
                }
            }
        }
    }

    override fun close() {
        pool.shutdown()
    }
}

/** Multi-model translation engine with direct + English-pivot routing, budgeting and hot updates. */
class TranslationEngine private constructor(
    handle: Long,
    capacity: Int,
    parallelism: Int
) : Closeable {
    enum class Storage(val raw: Int) { OWNED(1), MAPPED_IMMUTABLE(2) }
    enum class Tier(val raw: Int) { AUTO(0), FAST(1), BALANCED(2), QUALITY(3) }
    enum class MatchPolicy(val raw: Int) { PREFER(0), STRICT(1) }
    enum class Mode(val raw: Int) { GUARDED(0), MOZILLA(1) }
    enum class Format(val raw: Int) { AUTOMATIC(0), NATURAL(1), FAITHFUL(2) }
    enum class Health(val raw: Int) { MISSING(0), VERIFIED(1), CORRUPT(2) }
    enum class Release(val raw: Int) { NOT_RESIDENT(0), RELEASED(1), DEFERRED(2) }
    enum class Preload(val raw: Int) { RESIDENT(0), LOADED(1), SKIPPED(2) }

    data class Installation(
        val content: ByteArray,
        val directory: String,
        val generation: Long,
        val health: Health = Health.VERIFIED
    )

    data class ModelKey(
        val source: String,
        val target: String,
        val version: String,
        val content: ByteArray
    ) {
        internal fun encode(): Array<ByteArray> {
            if (source.isEmpty() || target.isEmpty() || version.isEmpty() || content.size != 32) {
                throw EngineError(1)
            }
            return arrayOf(source.engineUtf8(), target.engineUtf8(), version.engineUtf8(), content)
        }
    }

    data class Estimate(
        val content: ByteArray,
        val resident: Long,
        val loading: Long,
        val session: Long,
        val mappedAllowance: Long = 0L
    )

    data class Budget(
        val limit: Long,
        val estimates: List<Estimate> = emptyList(),
        val autoEstimate: Boolean = false
    )

    data class MobileProfile(
        val storage: Storage,
        val budgetLimit: Long,
        val idleCacheBytes: Long,
        val capacity: Int,
        val parallelism: Int,
        val maxTasks: Int
    ) {
        companion object {
            /** <= 4 GB RAM or wearables: evict immediately when idle. */
            val LOW_MEMORY = MobileProfile(
                storage = Storage.OWNED,
                budgetLimit = 160L shl 20,
                idleCacheBytes = 0L,
                capacity = 2,
                parallelism = 1,
                maxTasks = 2
            )

            /** 6-8 GB mainstream Android devices: mapped weights with 96 MiB idle cache. */
            val STANDARD = MobileProfile(
                storage = Storage.MAPPED_IMMUTABLE,
                budgetLimit = 256L shl 20,
                idleCacheBytes = 96L shl 20,
                capacity = 4,
                parallelism = 1,
                maxTasks = 4
            )

            /** >= 12 GB flagship devices: dual concurrency with 192 MiB idle cache. */
            val HIGH_MEMORY = MobileProfile(
                storage = Storage.MAPPED_IMMUTABLE,
                budgetLimit = 384L shl 20,
                idleCacheBytes = 192L shl 20,
                capacity = 6,
                parallelism = 2,
                maxTasks = 6
            )
        }
    }

    data class TrimResult(val released: Long, val deferred: Long)

    data class MemoryStats(
        val resident: Long, val inFlight: Long, val loading: Long, val loads: Long,
        val hits: Long, val generation: Long, val modelEstimate: Long, val mappedBytes: Long,
        val mappedAllowance: Long, val idleSessions: Long, val requests: Long,
        val reserved: Long, val results: Long
    )

    data class ModelState(val model: TranslationPlan.Leg, val health: Health, val resident: Boolean)
    data class LanguageState(
        val source: String, val target: String,
        val route: TranslationPlan.Route, val installed: Boolean, val resident: Boolean
    )
    data class Inventory(val models: List<ModelState>, val languages: List<LanguageState>)

    companion object {
        private val opener = newDaemonDispatcher("translations-engine-open", 2)

        private fun packInstalls(installed: List<Installation>): Array<Any> {
            val contents = Array(installed.size) { installed[it].content }
            val dirs = Array(installed.size) { installed[it].directory.engineUtf8() }
            val gens = LongArray(installed.size) { installed[it].generation }
            val healths = IntArray(installed.size) { installed[it].health.raw }
            return arrayOf(contents, dirs, gens, healths)
        }

        private fun packEstimates(estimates: List<Estimate>): Pair<Array<ByteArray>, LongArray> {
            val contents = Array(estimates.size) { estimates[it].content }
            val nums = LongArray(estimates.size * 4)
            for (i in estimates.indices) {
                nums[i * 4 + 0] = estimates[i].resident
                nums[i * 4 + 1] = estimates[i].loading
                nums[i * 4 + 2] = estimates[i].session
                nums[i * 4 + 3] = estimates[i].mappedAllowance
            }
            return contents to nums
        }

        suspend fun open(
            catalog: ByteArray,
            installed: List<Installation>,
            storage: Storage = Storage.OWNED,
            capacity: Int = 4,
            parallelism: Int = 1,
            budget: Budget? = null
        ): TranslationEngine {
            if (capacity <= 0 || parallelism <= 0 || parallelism > capacity) throw EngineError(1)
            var handle = 0L
            try {
                withContext(opener) {
                    val packed = packInstalls(installed)
                    @Suppress("UNCHECKED_CAST")
                    val instContents = packed[0] as Array<ByteArray>
                    @Suppress("UNCHECKED_CAST")
                    val instDirs = packed[1] as Array<ByteArray>
                    val instGens = packed[2] as LongArray
                    val instHealths = packed[3] as IntArray
                    val (estContents, estNums) = packEstimates(budget?.estimates ?: emptyList())
                    val budgetMode = when {
                        budget == null -> 0
                        budget.autoEstimate -> 2
                        else -> 1
                    }
                    handle = Native.engineCreate(
                        storage.raw, budgetMode, budget?.limit ?: 0L,
                        estContents, estNums, catalog,
                        instContents, instDirs, instGens, instHealths
                    )
                }
                return TranslationEngine(handle, capacity, parallelism).also { handle = 0L }
            } finally {
                if (handle != 0L) {
                    val toFree = handle
                    withContext(NonCancellable + opener) {
                        Native.engineClose(toFree)
                        Native.engineFree(toFree)
                    }
                }
            }
        }
        suspend fun open(
            catalog: ByteArray,
            installed: List<Installation>,
            profile: MobileProfile,
            storage: Storage = profile.storage,
            estimates: List<Estimate> = emptyList()
        ): TranslationEngine {
            val engine = open(
                catalog = catalog,
                installed = installed,
                storage = storage,
                capacity = profile.capacity,
                parallelism = profile.parallelism,
                budget = Budget(limit = profile.budgetLimit, estimates = estimates, autoEstimate = true)
            )
            try {
                engine.setIdleCacheBytes(profile.idleCacheBytes)
                engine.setMaxTasks(profile.maxTasks)
                return engine
            } catch (t: Throwable) {
                engine.close()
                throw t
            }
        }
    }

    private val worker = BoundedExecutor("inference", capacity, parallelism)
    private val control = BoundedExecutor("control", capacity, 1)
    private val closer = newDaemonDispatcher("translations-engine-close", 1)

    private val lock = Any()
    private var raw: Long = handle
    private var activeCalls: Int = 0
    private var destroyed: Boolean = false
    @Volatile
    private var configuredIdleCacheBytes: Long? = null

    private fun <T> withEngine(block: (Long) -> T): T {
        val h = synchronized(lock) {
            if (destroyed || raw == 0L) throw EngineError(21)
            activeCalls += 1
            raw
        }
        try {
            return block(h)
        } finally {
            var toFree = 0L
            synchronized(lock) {
                activeCalls -= 1
                if (destroyed && activeCalls == 0 && raw != 0L) {
                    toFree = raw
                    raw = 0L
                }
            }
            if (toFree != 0L) {
                Native.engineFree(toFree)
                worker.close()
                control.close()
                closer.close()
            }
        }
    }

    override fun close() {
        var toClose = 0L
        var toFree = 0L
        synchronized(lock) {
            if (raw != 0L) toClose = raw
            destroyed = true
            if (activeCalls == 0 && raw != 0L) {
                toFree = raw
                raw = 0L
            }
        }
        if (toClose != 0L) Native.engineClose(toClose)
        if (toFree != 0L) {
            Native.engineFree(toFree)
            worker.close()
            control.close()
            closer.close()
        }
    }

    suspend fun closeAndWait() {
        val h = synchronized(lock) {
            if (raw == 0L) return
            activeCalls += 1
            destroyed = true
            raw
        }
        Native.engineClose(h)
        try {
            withContext(NonCancellable + closer) { Native.engineCloseAndWait(h) }
        } finally {
            var toFree = 0L
            synchronized(lock) {
                activeCalls -= 1
                if (destroyed && activeCalls == 0 && raw != 0L) {
                    toFree = raw
                    raw = 0L
                }
            }
            if (toFree != 0L) {
                Native.engineFree(toFree)
                worker.close()
                control.close()
                closer.close()
            }
        }
    }

    suspend fun updateInventory(catalog: ByteArray, installed: List<Installation>) {
        control.run {
            withEngine { h ->
                val packed = packInstalls(installed)
                @Suppress("UNCHECKED_CAST")
                Native.engineUpdateInventory(
                    h, catalog,
                    packed[0] as Array<ByteArray>, packed[1] as Array<ByteArray>,
                    packed[2] as LongArray, packed[3] as IntArray
                )
            }
        }
    }

    suspend fun updateCosts(estimates: List<Estimate>) {
        control.run {
            withEngine { h ->
                val (contents, nums) = packEstimates(estimates)
                Native.engineUpdateCosts(h, contents, nums)
            }
        }
    }

    suspend fun setMemoryLimit(bytes: Long) {
        control.run { withEngine { h -> Native.engineSetMemoryLimit(h, bytes) } }
    }

    suspend fun setIdleCacheBytes(bytes: Long?) {
        control.run {
            withEngine { h ->
                Native.engineSetIdleCache(h, bytes != null, bytes ?: 0L)
                configuredIdleCacheBytes = bytes
            }
        }
    }

    /**
     * Map Android ComponentCallbacks2.onTrimMemory(level) to one-shot cache eviction
     * without cancelling in-flight user translations.
     */
    suspend fun handleTrimMemory(level: Int): TrimResult {
        val base = configuredIdleCacheBytes ?: (64L shl 20)
        val target = when {
            level >= 60 || level == 15 -> 0L // MODERATE / COMPLETE / RUNNING_CRITICAL
            level >= 40 || level == 10 -> base / 4L // BACKGROUND / RUNNING_LOW
            level >= 20 || level == 5 -> base / 2L // UI_HIDDEN / RUNNING_MODERATE
            else -> base
        }
        return trimMemory(target)
    }

    suspend fun setMaxTasks(limit: Int?) {
        control.run { withEngine { h -> Native.engineSetMaxTasks(h, limit != null, limit ?: 0) } }
    }

    suspend fun resolve(
        source: String,
        target: String,
        tier: Tier = Tier.AUTO,
        policy: MatchPolicy = MatchPolicy.PREFER,
        allowPivot: Boolean = true,
        mode: Mode = Mode.GUARDED,
        format: Format = Format.AUTOMATIC,
        first: ModelKey? = null,
        second: ModelKey? = null
    ): TranslationPlan = control.run {
        withEngine { h ->
            val planHandle = Native.engineResolve(
                h, source.engineUtf8(), target.engineUtf8(),
                tier.raw, policy.raw, allowPivot, mode.raw, format.raw,
                first?.encode(), second?.encode()
            )
            TranslationPlan(planHandle)
        }
    }

    suspend fun listInventory(): Inventory = control.run {
        withEngine { h ->
            val packed = Native.engineList(h)
            val mInts = packed[0] as IntArray
            val mGens = packed[1] as LongArray
            @Suppress("UNCHECKED_CAST")
            val mBytes = packed[2] as Array<ByteArray>
            val lInts = packed[3] as IntArray
            @Suppress("UNCHECKED_CAST")
            val lBytes = packed[4] as Array<ByteArray>

            val models = List(mGens.size) { i ->
                val key = ModelKey(
                    source = mBytes[i * 4 + 0].utf8String(),
                    target = mBytes[i * 4 + 1].utf8String(),
                    version = mBytes[i * 4 + 2].utf8String(),
                    content = mBytes[i * 4 + 3]
                )
                val leg = TranslationPlan.Leg(
                    key = key,
                    tier = Tier.values().firstOrNull { it.raw == mInts[i * 6 + 0] } ?: Tier.AUTO,
                    architecture = mInts[i * 6 + 1],
                    channel = mInts[i * 6 + 2],
                    adjustments = mInts[i * 6 + 3],
                    generation = mGens[i]
                )
                val health = Health.values().firstOrNull { it.raw == mInts[i * 6 + 4] } ?: Health.MISSING
                ModelState(leg, health, mInts[i * 6 + 5] != 0)
            }
            val languages = List(lInts.size / 3) { i ->
                val route = TranslationPlan.Route.values().firstOrNull { it.raw == lInts[i * 3 + 0] }
                    ?: TranslationPlan.Route.IDENTITY
                LanguageState(
                    source = lBytes[i * 2 + 0].utf8String(),
                    target = lBytes[i * 2 + 1].utf8String(),
                    route = route,
                    installed = lInts[i * 3 + 1] != 0,
                    resident = lInts[i * 3 + 2] != 0
                )
            }
            Inventory(models, languages)
        }
    }

    suspend fun preload(plan: TranslationPlan): List<Preload> {
        val exec = if (plan.route == TranslationPlan.Route.IDENTITY) control else worker
        return exec.run { cancel ->
            withEngine { h ->
                plan.useHandle { p ->
                    val rawStates = Native.enginePreload(h, p, cancel)
                    List(plan.legs.size) { i ->
                        Preload.values().firstOrNull { it.raw == rawStates[i] } ?: Preload.SKIPPED
                    }
                }
            }
        }
    }

    suspend fun translate(
        text: String,
        source: String,
        target: String,
        tier: Tier = Tier.AUTO,
        policy: MatchPolicy = MatchPolicy.PREFER,
        allowPivot: Boolean = true,
        mode: Mode = Mode.GUARDED,
        format: Format = Format.AUTOMATIC,
        first: ModelKey? = null,
        second: ModelKey? = null
    ): EngineRow = resolve(source, target, tier, policy, allowPivot, mode, format, first, second).use { plan ->
        translate(text, plan)
    }

    suspend fun translate(text: String, plan: TranslationPlan): EngineRow =
        translateBatch(listOf(text), plan)[0]

    suspend fun translateDetailed(text: String, plan: TranslationPlan): EngineRow =
        translateBatchDetailed(listOf(text), plan)[0]

    suspend fun translateBatch(texts: List<String>, plan: TranslationPlan): List<EngineRow> =
        runTranslate(texts, plan, detailed = false)

    suspend fun translateBatchDetailed(texts: List<String>, plan: TranslationPlan): List<EngineRow> =
        runTranslate(texts, plan, detailed = true)

    private suspend fun runTranslate(
        texts: List<String>,
        plan: TranslationPlan,
        detailed: Boolean
    ): List<EngineRow> {
        if (texts.size > 4096) throw EngineError(7, stage = 3)
        val exec = if (plan.route == TranslationPlan.Route.IDENTITY) control else worker
        return exec.run { cancel ->
            withEngine { h ->
                plan.useHandle { p ->
                    val lens = IntArray(texts.size)
                    val blobs = Array(texts.size) { i ->
                        val s = texts[i]
                        if (s.length > 1_048_576) {
                            lens[i] = s.length
                            byteArrayOf()
                        } else {
                            val bytes = try {
                                s.encodeToByteArray(throwOnInvalidSequence = true)
                            } catch (_: CharacterCodingException) {
                                byteArrayOf(0xFF.toByte())
                            }
                            lens[i] = bytes.size
                            if (bytes.size > 1_048_576) byteArrayOf() else bytes
                        }
                    }
                    val packed = Native.engineTranslateBatch(h, p, cancel, blobs, lens, detailed)
                    val meta = packed[0] as IntArray
                    @Suppress("UNCHECKED_CAST")
                    val outBlobs = packed[1] as Array<ByteArray>
                    @Suppress("UNCHECKED_CAST")
                    val skips = packed[2] as Array<IntArray>
                    @Suppress("UNCHECKED_CAST")
                    val errs = packed[3] as Array<EngineError?>
                    List(texts.size) { i ->
                        EngineRow(
                            status = EngineRow.Status.values().firstOrNull { it.raw == meta[i * 2 + 0] }
                                ?: EngineRow.Status.FAILED,
                            text = outBlobs[i * 3 + 0].utf8String(),
                            error = errs[i],
                            firstStops = outBlobs[i * 3 + 1],
                            secondStops = outBlobs[i * 3 + 2],
                            skipped = skips[i],
                            rewrapped = meta[i * 2 + 1]
                        )
                    }
                }
            }
        }
    }

    suspend fun unload(content: ByteArray): Release = control.run {
        withEngine { h ->
            val raw = Native.engineUnload(h, content)
            Release.values().firstOrNull { it.raw == raw } ?: Release.NOT_RESIDENT
        }
    }

    suspend fun trimMemory(target: Long): TrimResult = control.run {
        withEngine { h ->
            val pair = Native.engineTrimMemory(h, target)
            TrimResult(pair[0], pair[1])
        }
    }

    suspend fun invalidateCorrupt(content: ByteArray) {
        control.run { withEngine { h -> Native.engineInvalidate(h, null, content) } }
    }

    suspend fun invalidateRevoke(key: ModelKey) {
        control.run { withEngine { h -> Native.engineInvalidate(h, key.encode(), key.content) } }
    }

    suspend fun memoryStats(): MemoryStats = control.run {
        withEngine { h ->
            val s = Native.engineMemoryStats(h)
            MemoryStats(
                resident = s[0], inFlight = s[1], loading = s[2], loads = s[3],
                hits = s[4], generation = s[5], modelEstimate = s[6], mappedBytes = s[7],
                mappedAllowance = s[8], idleSessions = s[9], requests = s[10],
                reserved = s[11], results = s[12]
            )
        }
    }
}
