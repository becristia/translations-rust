// SPDX-License-Identifier: Apache-2.0
// Immutable generation-versioned local model store for TranslationEngine (Android API 24+ / JVM).
package org.translationsrust

import java.io.File
import java.io.FileInputStream
import java.io.FileOutputStream
import java.io.IOException
import java.security.MessageDigest
import java.util.UUID

class ModelStoreException(message: String) : IOException(message)

/**
 * Manages immutable, generation-versioned model package directories on disk so
 * [TranslationEngine.Storage.MAPPED_IMMUTABLE] never observes in-place overwrites
 * or truncation while active readers hold memory mappings.
 *
 * Recommended lifecycle:
 * 1. Open `ModelStore(context.noBackupFilesDir.resolve("translations-models"))` **before**
 *    `TranslationEngine.open(...)` so orphaned `.staging/` and superseded generations are
 *    safely swept with zero active mappings.
 * 2. Pass `store.installations()` to `TranslationEngine.open` and `updateInventory`.
 * 3. On `EngineError` with `code == 26` (`missing`) or `code == 19` (`repair`), download into
 *    `stagingDirectory(content)`, call `commit(content, staging, expectedFileSha256)`, and call
 *    `engine.updateInventory(catalog, store.installations())`.
 * 4. Call `reclaimUnused()` only after `engine.unload(content) == RELEASED` or `closeAndWait()`.
 */
class ModelStore(
    rootDir: File,
    pruneStaleOnOpen: Boolean = true
) {
    private data class Entry(val generation: Long, val health: TranslationEngine.Health)

    val root: File = rootDir.canonicalFile
    private val modelsRoot = File(root, "models")
    private val stagingRoot = File(root, ".staging")
    private val stateFile = File(root, "state.v1")
    private val lock = Any()
    private var nextGeneration: Long = 1L
    private val entries = LinkedHashMap<String, Entry>()

    init {
        if (!modelsRoot.isDirectory && !modelsRoot.mkdirs()) {
            throw ModelStoreException("Failed to create ${modelsRoot.path}")
        }
        if (!stagingRoot.isDirectory && !stagingRoot.mkdirs()) {
            throw ModelStoreException("Failed to create ${stagingRoot.path}")
        }
        synchronized(lock) {
            loadStateLocked()
            if (pruneStaleOnOpen) {
                reclaimUnusedLocked()
            }
        }
    }

    /** Creates an isolated staging directory for downloading a model package. */
    fun stagingDirectory(content: ByteArray): File {
        val hex = encodeHex(content)
        val dir = File(stagingRoot, "$hex-${UUID.randomUUID()}")
        if (!dir.mkdirs()) throw ModelStoreException("Failed to create staging dir ${dir.path}")
        return dir
    }

    /**
     * Validates a populated staging directory (rejecting symlinks and checking optional SHA-256
     * digests), atomically renames it to an immutable generation directory, persists `state.v1`,
     * and returns the resulting [TranslationEngine.Installation].
     */
    fun commit(
        content: ByteArray,
        stagingDir: File,
        expectedFileSha256: Map<String, ByteArray>? = null
    ): TranslationEngine.Installation {
        val hex = encodeHex(content)
        val stagingCanonical = stagingDir.canonicalFile
        if (!stagingCanonical.isDirectory) {
            throw ModelStoreException("Invalid staging directory: ${stagingDir.path}")
        }
        val children = stagingCanonical.listFiles()?.filter { !it.name.startsWith(".") }
            ?: throw ModelStoreException("Cannot list staging directory: ${stagingDir.path}")
        if (children.isEmpty()) {
            throw ModelStoreException("Staging directory is empty: ${stagingDir.path}")
        }

        val byName = LinkedHashMap<String, File>(children.size)
        for (child in children) {
            val childCanonical = child.canonicalFile
            if (!child.isFile || childCanonical.parentFile != stagingCanonical) {
                throw ModelStoreException("Symlink or non-regular entry rejected: ${child.name}")
            }
            byName[child.name] = child
        }

        if (expectedFileSha256 != null) {
            for ((name, expectedDigest) in expectedFileSha256) {
                val file = byName[name]
                    ?: throw ModelStoreException("Missing expected model file: $name")
                val actual = sha256(file)
                if (!actual.contentEquals(expectedDigest)) {
                    throw ModelStoreException("SHA-256 mismatch for $name")
                }
            }
        }

        return synchronized(lock) {
            val gen = nextGeneration
            nextGeneration += 1L
            val pkgDir = File(modelsRoot, hex)
            if (!pkgDir.isDirectory && !pkgDir.mkdirs()) {
                throw ModelStoreException("Failed to create ${pkgDir.path}")
            }
            val dest = File(pkgDir, "g$gen")
            if (dest.exists()) deleteRecursively(dest)
            if (!stagingCanonical.renameTo(dest)) {
                throw ModelStoreException("Atomic move failed: ${stagingCanonical.path} -> ${dest.path}")
            }
            entries[hex] = Entry(gen, TranslationEngine.Health.VERIFIED)
            saveStateLocked()
            TranslationEngine.Installation(
                content = content.copyOf(),
                directory = dest.absolutePath,
                generation = gen,
                health = TranslationEngine.Health.VERIFIED
            )
        }
    }

    /** Persists corrupt quarantine status for keys reported in [EngineError.repair]. */
    fun markCorrupt(repairKeys: List<ByteArray>) {
        synchronized(lock) {
            var changed = false
            for (key in repairKeys) {
                val hex = encodeHex(key)
                val existing = entries[hex]
                if (existing != null && existing.health != TranslationEngine.Health.CORRUPT) {
                    entries[hex] = existing.copy(health = TranslationEngine.Health.CORRUPT)
                    changed = true
                }
            }
            if (changed) saveStateLocked()
        }
    }

    /** Deregisters a package from `state.v1`. Old files stay intact until [reclaimUnused]. */
    fun remove(content: ByteArray) {
        val hex = encodeHex(content)
        synchronized(lock) {
            if (entries.remove(hex) != null) {
                saveStateLocked()
            }
        }
    }

    /** Returns the active installation snapshot ready for [TranslationEngine.open] / `updateInventory`. */
    fun installations(): List<TranslationEngine.Installation> = synchronized(lock) {
        entries.keys.sorted().mapNotNull { hex ->
            val entry = entries[hex] ?: return@mapNotNull null
            val content = decodeHex(hex) ?: return@mapNotNull null
            val dir = File(File(modelsRoot, hex), "g${entry.generation}")
            TranslationEngine.Installation(
                content = content,
                directory = dir.absolutePath,
                generation = entry.generation,
                health = entry.health
            )
        }
    }

    /**
     * Deletes orphaned `.staging/` directories and unreferenced generation directories.
     * Call ONLY when no active [TranslationEngine] readers hold superseded generations
     * (e.g. before `open()`, after `unload() == RELEASED`, or after `closeAndWait()`).
     */
    fun reclaimUnused(): Int = synchronized(lock) { reclaimUnusedLocked() }

    private fun loadStateLocked() {
        if (!stateFile.isFile) return
        val lines = stateFile.readLines(Charsets.UTF_8).filter { it.isNotBlank() }
        if (lines.isEmpty()) return
        val header = lines[0].split(' ')
        if (header.size != 2 || header[0] != "v1") {
            throw ModelStoreException("Corrupted state header: ${lines[0]}")
        }
        val parsedNext = header[1].toLongOrNull()
            ?: throw ModelStoreException("Invalid generation counter: ${lines[0]}")
        if (parsedNext < 1L) throw ModelStoreException("Invalid generation counter: $parsedNext")

        var maxGen = 0L
        for (i in 1 until lines.size) {
            val parts = lines[i].split(' ')
            if (parts.size != 3 || parts[0].length != 64 || decodeHex(parts[0]) == null) {
                throw ModelStoreException("Corrupted state entry: ${lines[i]}")
            }
            val hex = parts[0]
            val gen = parts[1].toLongOrNull()
                ?: throw ModelStoreException("Invalid generation: ${lines[i]}")
            val rawHealth = parts[2].toIntOrNull()
                ?: throw ModelStoreException("Invalid health: ${lines[i]}")
            val health = when (rawHealth) {
                TranslationEngine.Health.VERIFIED.raw -> TranslationEngine.Health.VERIFIED
                TranslationEngine.Health.CORRUPT.raw -> TranslationEngine.Health.CORRUPT
                else -> throw ModelStoreException("Unsupported health value: $rawHealth")
            }
            val dir = File(File(modelsRoot, hex), "g$gen")
            if (dir.isDirectory) {
                entries[hex] = Entry(gen, health)
                if (gen > maxGen) maxGen = gen
            }
        }
        nextGeneration = maxOf(parsedNext, maxGen + 1L)
    }

    private fun saveStateLocked() {
        val sb = StringBuilder()
        sb.append("v1 ").append(nextGeneration).append('\n')
        for (hex in entries.keys.sorted()) {
            val e = entries[hex] ?: continue
            sb.append(hex).append(' ').append(e.generation).append(' ').append(e.health.raw).append('\n')
        }
        val tmp = File(root, "state.v1.tmp")
        FileOutputStream(tmp).use { out ->
            out.write(sb.toString().toByteArray(Charsets.UTF_8))
            out.flush()
            out.fd.sync()
        }
        if (!tmp.renameTo(stateFile)) {
            if (stateFile.exists() && !stateFile.delete()) {
                tmp.delete()
                throw ModelStoreException("Failed to replace ${stateFile.path}")
            }
            if (!tmp.renameTo(stateFile)) {
                tmp.delete()
                throw ModelStoreException("Failed to persist ${stateFile.path}")
            }
        }
    }

    private fun reclaimUnusedLocked(): Int {
        var removed = 0
        stagingRoot.listFiles()?.forEach { item ->
            deleteRecursively(item)
            removed += 1
        }
        modelsRoot.listFiles()?.forEach { pkgDir ->
            val hex = pkgDir.name
            val active = entries[hex]?.let { "g${it.generation}" }
            pkgDir.listFiles()?.forEach { genDir ->
                if (genDir.name != active) {
                    deleteRecursively(genDir)
                    removed += 1
                }
            }
            if (active == null) {
                deleteRecursively(pkgDir)
            }
        }
        return removed
    }

    companion object {
        private val HEX_CHARS = "0123456789abcdef".toCharArray()

        /** Computes streaming SHA-256 of a file in 64 KiB chunks. */
        fun sha256(file: File): ByteArray {
            val md = MessageDigest.getInstance("SHA-256")
            val buf = ByteArray(65_536)
            FileInputStream(file).use { input ->
                while (true) {
                    val n = input.read(buf)
                    if (n <= 0) break
                    md.update(buf, 0, n)
                }
            }
            return md.digest()
        }

        private fun encodeHex(bytes: ByteArray): String {
            if (bytes.size != 32) throw ModelStoreException("Content key must be 32 bytes")
            val out = CharArray(64)
            for (i in 0 until 32) {
                val v = bytes[i].toInt() and 0xFF
                out[i * 2] = HEX_CHARS[v ushr 4]
                out[i * 2 + 1] = HEX_CHARS[v and 0x0F]
            }
            return String(out)
        }

        private fun decodeHex(hex: String): ByteArray? {
            if (hex.length != 64) return null
            val out = ByteArray(32)
            for (i in 0 until 32) {
                val hi = Character.digit(hex[i * 2], 16)
                val lo = Character.digit(hex[i * 2 + 1], 16)
                if (hi < 0 || lo < 0) return null
                out[i] = ((hi shl 4) or lo).toByte()
            }
            return out
        }

        private fun deleteRecursively(target: File) {
            if (target.isDirectory) {
                target.listFiles()?.forEach { deleteRecursively(it) }
            }
            target.delete()
        }
    }
}
