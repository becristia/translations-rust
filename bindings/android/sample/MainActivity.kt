// SPDX-License-Identifier: Apache-2.0
// Two-tab offline translation example app for Android (Translate + Offline Model Downloads).
// Uses zero third-party UI/network libraries: pure Android SDK + Kotlin Coroutines + org.translationsrust.
package org.translationsrust.sample

import android.app.Activity
import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import android.graphics.*
import android.graphics.drawable.Drawable
import android.graphics.drawable.GradientDrawable
import android.os.Build
import android.os.Bundle
import android.text.Editable
import android.text.InputType
import android.text.TextUtils
import android.text.TextWatcher
import android.view.Gravity
import android.view.View
import android.view.ViewGroup
import android.view.WindowInsetsController
import android.widget.*
import java.io.File
import java.io.FileOutputStream
import java.net.HttpURLConnection
import java.net.URL
import java.util.Locale
import java.util.zip.GZIPInputStream
import kotlinx.coroutines.*
import org.json.JSONObject
import org.translationsrust.*

private data class DownloadFileSpec(
    val name: String,
    val path: String,
    val size: Long,
    val sha256: ByteArray
)

private data class DownloadModelSpec(
    val contentHex: String,
    val contentBytes: ByteArray,
    val source: String,
    val target: String,
    val version: String,
    val architecture: String,
    val totalBytes: Long,
    val files: List<DownloadFileSpec>
) {
    val pairTitle: String
        get() = "\u200E\u2066${LangCatalog.displayName(source)}\u2069 → \u2066${LangCatalog.displayName(target)}\u2069"
}

private object AppPalette {
    const val CANVAS = 0xFFF2F5FA.toInt()
    const val WHITE = 0xFFFFFFFF.toInt()
    const val BORDER = 0xFFE6ECF5.toInt()
    const val DIVIDER = 0xFFEFF3F8.toInt()
    const val TEXT_PRIMARY = 0xFF0F172A.toInt()
    const val TEXT_SECONDARY = 0xFF475569.toInt()
    const val TEXT_MUTED = 0xFF64748B.toInt()
    const val TEXT_HINT = 0xFF94A3B8.toInt()
    const val COBALT = 0xFF2563EB.toInt()
    const val COBALT_DEEP = 0xFF1E3A8A.toInt()
    const val COBALT_LIGHT = 0xFF3B82F6.toInt()
    const val COBALT_SOFT = 0xFFEEF4FF.toInt()
    const val COBALT_BORDER = 0xFFCFE0FF.toInt()
    const val OUTPUT_BG = 0xFFF6F9FF.toInt()
    const val OUTPUT_BORDER = 0xFFD3E3FF.toInt()
    const val EMERALD = 0xFF059669.toInt()
    const val EMERALD_SOFT = 0xFFECFDF5.toInt()
    const val INDIGO = 0xFF4338CA.toInt()
    const val INDIGO_SOFT = 0xFFEEF2FF.toInt()
    const val AMBER = 0xFFB45309.toInt()
    const val AMBER_SOLID = 0xFFD97706.toInt()
    const val AMBER_SOFT = 0xFFFFFBEB.toInt()
    const val ROSE = 0xFFDC2626.toInt()
    const val ROSE_SOFT = 0xFFFEF2F2.toInt()
    const val SEGMENT_TRACK = 0xFFE5EBF4.toInt()
    const val CHIP_GRAY = 0xFFF1F5F9.toInt()
}

private enum class VectorGlyph { TRANSLATE, DOWNLOAD, SWAP, COPY, CHECK, TRASH, CLOSE, SEARCH, CLEAN }

private class VectorIconDrawable(
    private val glyph: VectorGlyph,
    private val tintColor: Int,
    private val sizePx: Int
) : Drawable() {
    private val paint = Paint(Paint.ANTI_ALIAS_FLAG).apply {
        color = tintColor
        style = Paint.Style.STROKE
        strokeCap = Paint.Cap.ROUND
        strokeJoin = Paint.Join.ROUND
    }

    override fun getIntrinsicWidth(): Int = sizePx
    override fun getIntrinsicHeight(): Int = sizePx

    override fun draw(canvas: Canvas) {
        val w = bounds.width().toFloat().takeIf { it > 0f } ?: sizePx.toFloat()
        val h = bounds.height().toFloat().takeIf { it > 0f } ?: sizePx.toFloat()
        val s = minOf(w, h)
        val dx = bounds.left + (w - s) / 2f
        val dy = bounds.top + (h - s) / 2f
        paint.strokeWidth = s * 0.085f
        canvas.save()
        canvas.translate(dx, dy)
        when (glyph) {
            VectorGlyph.TRANSLATE -> {
                // Clean A/文 stylized translate glyph
                canvas.drawLine(s * 0.16f, s * 0.28f, s * 0.56f, s * 0.28f, paint)
                canvas.drawLine(s * 0.36f, s * 0.16f, s * 0.36f, s * 0.28f, paint)
                val p1 = Path().apply {
                    moveTo(s * 0.48f, s * 0.28f)
                    quadTo(s * 0.42f, s * 0.58f, s * 0.18f, s * 0.72f)
                }
                canvas.drawPath(p1, paint)
                val p2 = Path().apply {
                    moveTo(s * 0.26f, s * 0.40f)
                    quadTo(s * 0.36f, s * 0.58f, s * 0.54f, s * 0.68f)
                }
                canvas.drawPath(p2, paint)
                // Latin 'A' at bottom-right
                canvas.drawLine(s * 0.56f, s * 0.84f, s * 0.71f, s * 0.44f, paint)
                canvas.drawLine(s * 0.71f, s * 0.44f, s * 0.86f, s * 0.84f, paint)
                canvas.drawLine(s * 0.61f, s * 0.72f, s * 0.81f, s * 0.72f, paint)
            }
            VectorGlyph.DOWNLOAD -> {
                canvas.drawCircle(s * 0.5f, s * 0.5f, s * 0.38f, paint)
                canvas.drawLine(s * 0.5f, s * 0.30f, s * 0.5f, s * 0.66f, paint)
                canvas.drawLine(s * 0.36f, s * 0.54f, s * 0.5f, s * 0.68f, paint)
                canvas.drawLine(s * 0.64f, s * 0.54f, s * 0.5f, s * 0.68f, paint)
            }
            VectorGlyph.SWAP -> {
                canvas.drawLine(s * 0.22f, s * 0.36f, s * 0.78f, s * 0.36f, paint)
                canvas.drawLine(s * 0.64f, s * 0.22f, s * 0.78f, s * 0.36f, paint)
                canvas.drawLine(s * 0.64f, s * 0.50f, s * 0.78f, s * 0.36f, paint)
                canvas.drawLine(s * 0.78f, s * 0.66f, s * 0.22f, s * 0.66f, paint)
                canvas.drawLine(s * 0.36f, s * 0.52f, s * 0.22f, s * 0.66f, paint)
                canvas.drawLine(s * 0.36f, s * 0.80f, s * 0.22f, s * 0.66f, paint)
            }
            VectorGlyph.COPY -> {
                canvas.drawRoundRect(s * 0.36f, s * 0.34f, s * 0.82f, s * 0.84f, s * 0.08f, s * 0.08f, paint)
                val back = Path().apply {
                    moveTo(s * 0.64f, s * 0.34f)
                    lineTo(s * 0.64f, s * 0.22f)
                    lineTo(s * 0.20f, s * 0.22f)
                    lineTo(s * 0.20f, s * 0.68f)
                    lineTo(s * 0.36f, s * 0.68f)
                }
                canvas.drawPath(back, paint)
            }
            VectorGlyph.CHECK -> {
                canvas.drawCircle(s * 0.5f, s * 0.5f, s * 0.38f, paint)
                canvas.drawLine(s * 0.33f, s * 0.52f, s * 0.45f, s * 0.64f, paint)
                canvas.drawLine(s * 0.45f, s * 0.64f, s * 0.68f, s * 0.38f, paint)
            }
            VectorGlyph.TRASH -> {
                canvas.drawLine(s * 0.20f, s * 0.30f, s * 0.80f, s * 0.30f, paint)
                canvas.drawLine(s * 0.38f, s * 0.20f, s * 0.62f, s * 0.20f, paint)
                canvas.drawRoundRect(s * 0.28f, s * 0.30f, s * 0.72f, s * 0.82f, s * 0.06f, s * 0.06f, paint)
                canvas.drawLine(s * 0.43f, s * 0.44f, s * 0.43f, s * 0.68f, paint)
                canvas.drawLine(s * 0.57f, s * 0.44f, s * 0.57f, s * 0.68f, paint)
            }
            VectorGlyph.CLOSE -> {
                canvas.drawLine(s * 0.28f, s * 0.28f, s * 0.72f, s * 0.72f, paint)
                canvas.drawLine(s * 0.72f, s * 0.28f, s * 0.28f, s * 0.72f, paint)
            }
            VectorGlyph.SEARCH -> {
                canvas.drawCircle(s * 0.44f, s * 0.44f, s * 0.26f, paint)
                canvas.drawLine(s * 0.63f, s * 0.63f, s * 0.82f, s * 0.82f, paint)
            }
            VectorGlyph.CLEAN -> {
                canvas.drawLine(s * 0.50f, s * 0.16f, s * 0.50f, s * 0.42f, paint)
                canvas.drawLine(s * 0.50f, s * 0.58f, s * 0.50f, s * 0.84f, paint)
                canvas.drawLine(s * 0.16f, s * 0.50f, s * 0.42f, s * 0.50f, paint)
                canvas.drawLine(s * 0.58f, s * 0.50f, s * 0.84f, s * 0.50f, paint)
                canvas.drawCircle(s * 0.50f, s * 0.50f, s * 0.08f, paint)
            }
        }
        canvas.restore()
    }

    override fun setAlpha(alpha: Int) { paint.alpha = alpha }
    override fun setColorFilter(cf: ColorFilter?) { paint.colorFilter = cf }
    @Deprecated("Deprecated in Java")
    override fun getOpacity(): Int = PixelFormat.TRANSLUCENT
}

private object LangCatalog {
    val featured = listOf(
        "zh" to "中文",
        "en" to "English",
        "ja" to "日本語",
        "ko" to "한국어",
        "es" to "Español",
        "de" to "Deutsch",
        "fr" to "Français",
        "ar" to "العربية",
        "ru" to "Русский",
        "pt" to "Português",
        "it" to "Italiano",
        "da" to "Dansk",
        "nl" to "Nederlands",
        "pl" to "Polski",
        "tr" to "Türkçe",
        "vi" to "Tiếng Việt"
    )

    val samples = mapOf(
        "zh" to "明天见。今天的会议改到下午三点开始，请准时参加。",
        "en" to "Good morning! The offline translation engine runs completely on-device without internet.",
        "ja" to "おはようございます。今日の会議は午後三時に変更になりました。",
        "ko" to "안녕하세요. 오프라인 번역 엔진이 네트워크 없이 기기에서 바로 동작합니다.",
        "es" to "Hola, mundo. Esta es una prueba de traducción sin conexión.",
        "de" to "Guten Morgen. Die Offline-Übersetzung funktioniert direkt auf dem Gerät.",
        "fr" to "Bonjour ! La traduction hors ligne fonctionne directement sur votre appareil.",
        "ar" to "مرحبا. يعمل محرك الترجمة الفورية دون اتصال بالإنترنت مباشرة على الجهاز."
    )

    fun displayName(code: String): String {
        featured.firstOrNull { it.first == code }?.let { return it.second }
        val loc = Locale.forLanguageTag(code).displayLanguage
        return if (loc.isNotBlank() && loc != code) loc else code.uppercase(Locale.US)
    }

    fun formatBytes(bytes: Long): String {
        val mb = bytes / (1024.0 * 1024.0)
        return if (mb >= 1.0) String.format(Locale.US, "%.1f MB", mb)
        else String.format(Locale.US, "%.0f KB", bytes / 1024.0)
    }

    fun hexToBytes(hex: String): ByteArray {
        val out = ByteArray(hex.length / 2)
        for (i in out.indices) {
            out[i] = ((Character.digit(hex[i * 2], 16) shl 4) or Character.digit(hex[i * 2 + 1], 16)).toByte()
        }
        return out
    }

    fun bytesToHex(bytes: ByteArray): String =
        bytes.joinToString("") { "%02x".format(it.toInt() and 0xFF) }
}

class MainActivity : Activity() {
    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.Default)

    private var baseUrl = ""
    private var catalogBytes = ByteArray(0)
    private var store: ModelStore? = null
    private var engine: TranslationEngine? = null
    private var allModels: List<DownloadModelSpec> = emptyList()
    private var modelByHex: Map<String, DownloadModelSpec> = emptyMap()

    private val installedHex = linkedSetOf<String>()
    private val corruptHex = linkedSetOf<String>()
    private val downloadProgress = linkedMapOf<String, Int>()
    private val downloadJobs = linkedMapOf<String, Job>()
    private var translateJob: Job? = null

    private var sourceCode = "zh"
    private var targetCode = "en"
    private var missingKeys: List<String> = emptyList()
    private var repairKeys: List<String> = emptyList()
    private var onlyDownloaded = false
    private var searchQuery = ""
    private var currentTab = 0
    private var suppressSpinnerEvents = false

    // Header & Nav Views
    private lateinit var headerTitle: TextView
    private lateinit var headerBadgeDot: View
    private lateinit var headerBadgeText: TextView
    private lateinit var translateContainer: View
    private lateinit var modelsContainer: View
    private lateinit var navTranslatePill: FrameLayout
    private lateinit var navTranslateIcon: ImageView
    private lateinit var navTranslateLabel: TextView
    private lateinit var navModelsPill: FrameLayout
    private lateinit var navModelsIcon: ImageView
    private lateinit var navModelsLabel: TextView

    // Translate Tab Views
    private lateinit var srcSpinner: Spinner
    private lateinit var dstSpinner: Spinner
    private lateinit var srcLangTitle: TextView
    private lateinit var srcLangBadge: TextView
    private lateinit var clearBtn: View
    private lateinit var missingCard: LinearLayout
    private lateinit var missingIconWrap: FrameLayout
    private lateinit var missingTitle: TextView
    private lateinit var missingSub: TextView
    private lateinit var missingProgressBox: LinearLayout
    private lateinit var missingProgress: ProgressBar
    private lateinit var missingProgressText: TextView
    private lateinit var missingActionBtn: TextView
    private lateinit var inputEdit: EditText
    private lateinit var routePill: LinearLayout
    private lateinit var routeDot: View
    private lateinit var routeLabel: TextView
    private lateinit var translateBtn: TextView
    private lateinit var outputCard: LinearLayout
    private lateinit var outputLangText: TextView
    private lateinit var outputMetaChip: TextView
    private lateinit var copyChip: LinearLayout
    private lateinit var copyIcon: ImageView
    private lateinit var copyLabel: TextView
    private lateinit var outputText: TextView
    private lateinit var statusLine: TextView

    // Models Tab Views
    private lateinit var heroCountText: TextView
    private lateinit var heroTotalText: TextView
    private lateinit var heroSizeChip: TextView
    private lateinit var filterAllBtn: TextView
    private lateinit var filterDoneBtn: TextView
    private lateinit var emptyStateView: LinearLayout
    private lateinit var emptyTitle: TextView
    private lateinit var emptySub: TextView
    private lateinit var modelsListView: ListView
    private lateinit var modelsAdapter: ModelListAdapter
    private var filteredModels: List<DownloadModelSpec> = emptyList()

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        setContentView(buildRootView())
        configureSystemBars()
        selectTab(0)
        bootstrap()
    }

    @Suppress("DEPRECATION")
    private fun configureSystemBars() {
        window.statusBarColor = AppPalette.CANVAS
        window.navigationBarColor = AppPalette.WHITE
        val decor = window.decorView
        decor.post {
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
                window.insetsController?.setSystemBarsAppearance(
                    WindowInsetsController.APPEARANCE_LIGHT_STATUS_BARS or
                        WindowInsetsController.APPEARANCE_LIGHT_NAVIGATION_BARS,
                    WindowInsetsController.APPEARANCE_LIGHT_STATUS_BARS or
                        WindowInsetsController.APPEARANCE_LIGHT_NAVIGATION_BARS
                )
            } else {
                decor.systemUiVisibility = View.SYSTEM_UI_FLAG_LIGHT_STATUS_BAR
            }
        }
    }

    private fun dp(v: Int): Int = (v * resources.displayMetrics.density).toInt()
    private fun dpF(v: Int): Float = v * resources.displayMetrics.density

    private fun roundedRect(
        fill: Int,
        radiusDp: Int,
        strokeColor: Int? = null,
        strokeDp: Int = 1
    ): GradientDrawable = GradientDrawable().apply {
        setColor(fill)
        cornerRadius = dpF(radiusDp)
        if (strokeColor != null) setStroke(dp(strokeDp), strokeColor)
    }

    private fun gradientRect(colors: IntArray, radiusDp: Int, strokeColor: Int? = null): GradientDrawable =
        GradientDrawable(GradientDrawable.Orientation.TL_BR, colors).apply {
            cornerRadius = dpF(radiusDp)
            if (strokeColor != null) setStroke(dp(1), strokeColor)
        }

    private fun dotView(color: Int, sizeDp: Int = 7): View = View(this).apply {
        layoutParams = LinearLayout.LayoutParams(dp(sizeDp), dp(sizeDp)).apply {
            marginEnd = dp(6)
        }
        background = roundedRect(color, sizeDp)
    }

    private fun buildRootView(): View {
        val root = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            setBackgroundColor(AppPalette.CANVAS)
            fitsSystemWindows = true
        }

        // Seamless Editorial Header Bar
        val header = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER_VERTICAL
            setPadding(dp(18), dp(14), dp(18), dp(10))
        }
        headerTitle = TextView(this).apply {
            text = "Translate"
            textSize = 26f
            setTypeface(Typeface.DEFAULT_BOLD)
            setTextColor(AppPalette.TEXT_PRIMARY)
        }
        val statusPill = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER_VERTICAL
            background = roundedRect(AppPalette.WHITE, 16, AppPalette.BORDER)
            setPadding(dp(10), dp(6), dp(12), dp(6))
            setOnClickListener { selectTab(1) }
        }
        headerBadgeDot = dotView(AppPalette.COBALT)
        headerBadgeText = TextView(this).apply {
            text = "On-Device"
            textSize = 12f
            setTypeface(Typeface.DEFAULT_BOLD)
            setTextColor(AppPalette.TEXT_SECONDARY)
        }
        statusPill.addView(headerBadgeDot)
        statusPill.addView(headerBadgeText)

        header.addView(headerTitle, LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.WRAP_CONTENT, 1f))
        header.addView(statusPill)
        root.addView(header)

        // Tab content frame
        val contentFrame = FrameLayout(this)
        translateContainer = buildTranslateTab()
        modelsContainer = buildModelsTab()
        contentFrame.addView(translateContainer)
        contentFrame.addView(modelsContainer)
        root.addView(contentFrame, LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, 0, 1f))

        // Top hairline divider above Bottom Navigation
        root.addView(View(this).apply {
            setBackgroundColor(AppPalette.BORDER)
        }, LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, dp(1)))

        // Material 3-style Bottom Navigation Bar with active indicator pills
        val navBar = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            setBackgroundColor(AppPalette.WHITE)
            setPadding(dp(8), dp(8), dp(8), dp(10))
        }
        navBar.addView(buildNavItem(0, "Translate", VectorGlyph.TRANSLATE),
            LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.WRAP_CONTENT, 1f))
        navBar.addView(buildNavItem(1, "Models", VectorGlyph.DOWNLOAD),
            LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.WRAP_CONTENT, 1f))
        root.addView(navBar)
        return root
    }

    private fun buildNavItem(index: Int, title: String, glyph: VectorGlyph): View {
        val item = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            gravity = Gravity.CENTER_HORIZONTAL
            setPadding(dp(4), dp(2), dp(4), dp(2))
            setOnClickListener { selectTab(index) }
        }
        val pill = FrameLayout(this).apply {
            layoutParams = LinearLayout.LayoutParams(dp(58), dp(30))
        }
        val icon = ImageView(this).apply {
            setImageDrawable(VectorIconDrawable(glyph, AppPalette.TEXT_MUTED, dp(20)))
            scaleType = ImageView.ScaleType.CENTER
        }
        pill.addView(icon, FrameLayout.LayoutParams(dp(20), dp(20), Gravity.CENTER))
        val label = TextView(this).apply {
            text = title
            textSize = 11.5f
            gravity = Gravity.CENTER
            setPadding(0, dp(3), 0, 0)
        }
        item.addView(pill)
        item.addView(label)
        if (index == 0) {
            navTranslatePill = pill
            navTranslateIcon = icon
            navTranslateLabel = label
        } else {
            navModelsPill = pill
            navModelsIcon = icon
            navModelsLabel = label
        }
        return item
    }

    private fun buildTranslateTab(): View {
        val scroll = ScrollView(this).apply {
            isVerticalScrollBarEnabled = false
        }
        val col = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            setPadding(dp(16), dp(6), dp(16), dp(24))
        }

        // Floating Language Switcher Capsule
        val langCapsule = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER_VERTICAL
            background = roundedRect(AppPalette.WHITE, 28, AppPalette.BORDER)
            elevation = dpF(2)
            setPadding(dp(12), dp(6), dp(12), dp(6))
        }
        val langNames = LangCatalog.featured.map { it.second }
        val spinnerAdapter = ArrayAdapter(this, android.R.layout.simple_spinner_dropdown_item, langNames)
        srcSpinner = Spinner(this).apply { adapter = spinnerAdapter; setSelection(0) }
        dstSpinner = Spinner(this).apply { adapter = spinnerAdapter; setSelection(1) }
        val listener = object : AdapterView.OnItemSelectedListener {
            override fun onItemSelected(parent: AdapterView<*>?, view: View?, pos: Int, id: Long) {
                if (suppressSpinnerEvents) return
                sourceCode = LangCatalog.featured[srcSpinner.selectedItemPosition].first
                targetCode = LangCatalog.featured[dstSpinner.selectedItemPosition].first
                updateSourceHeading()
                refreshRouteAsync()
            }
            override fun onNothingSelected(parent: AdapterView<*>?) {}
        }
        srcSpinner.onItemSelectedListener = listener
        dstSpinner.onItemSelectedListener = listener

        val swapBtn = FrameLayout(this).apply {
            background = roundedRect(AppPalette.COBALT_SOFT, 20)
            setOnClickListener { swapLanguages() }
        }
        swapBtn.addView(ImageView(this).apply {
            setImageDrawable(VectorIconDrawable(VectorGlyph.SWAP, AppPalette.COBALT, dp(18)))
        }, FrameLayout.LayoutParams(dp(18), dp(18), Gravity.CENTER))

        langCapsule.addView(srcSpinner, LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.WRAP_CONTENT, 1f))
        langCapsule.addView(swapBtn, LinearLayout.LayoutParams(dp(40), dp(40)).apply {
            marginStart = dp(6); marginEnd = dp(6)
        })
        langCapsule.addView(dstSpinner, LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.WRAP_CONTENT, 1f))
        col.addView(langCapsule)

        // Smart Inline Missing / Repair Pack Banner
        missingCard = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            background = gradientRect(intArrayOf(0xFFF0F6FF.toInt(), 0xFFE6F0FF.toInt()), 20, AppPalette.COBALT_BORDER)
            setPadding(dp(16), dp(16), dp(16), dp(16))
            visibility = View.GONE
        }
        val missingTop = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER_VERTICAL
        }
        missingIconWrap = FrameLayout(this).apply {
            background = roundedRect(AppPalette.COBALT, 12)
        }
        missingIconWrap.addView(ImageView(this).apply {
            setImageDrawable(VectorIconDrawable(VectorGlyph.DOWNLOAD, AppPalette.WHITE, dp(20)))
        }, FrameLayout.LayoutParams(dp(20), dp(20), Gravity.CENTER))
        val missingTextCol = LinearLayout(this).apply { orientation = LinearLayout.VERTICAL }
        missingTitle = TextView(this).apply {
            textSize = 15f
            setTypeface(Typeface.DEFAULT_BOLD)
            setTextColor(AppPalette.TEXT_PRIMARY)
        }
        missingSub = TextView(this).apply {
            textSize = 12.5f
            setTextColor(AppPalette.TEXT_SECONDARY)
        }
        missingTextCol.addView(missingTitle)
        missingTextCol.addView(missingSub)
        missingTop.addView(missingIconWrap, LinearLayout.LayoutParams(dp(40), dp(40)).apply { marginEnd = dp(12) })
        missingTop.addView(missingTextCol, LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.WRAP_CONTENT, 1f))
        missingCard.addView(missingTop)

        missingProgressBox = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            visibility = View.GONE
        }
        missingProgress = ProgressBar(this, null, android.R.attr.progressBarStyleHorizontal).apply {
            max = 100
        }
        val progRow = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER_VERTICAL
        }
        missingProgressText = TextView(this).apply {
            textSize = 12f
            setTextColor(AppPalette.COBALT_DEEP)
        }
        val cancelMissingLink = TextView(this).apply {
            text = "Cancel"
            textSize = 12f
            setTypeface(Typeface.DEFAULT_BOLD)
            setTextColor(AppPalette.ROSE)
            setPadding(dp(8), dp(4), 0, dp(4))
            setOnClickListener {
                val keys = if (repairKeys.isNotEmpty()) repairKeys else missingKeys
                keys.forEach { cancelDownload(it) }
            }
        }
        progRow.addView(missingProgressText, LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.WRAP_CONTENT, 1f))
        progRow.addView(cancelMissingLink)
        missingProgressBox.addView(missingProgress, LinearLayout.LayoutParams(
            ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT
        ))
        missingProgressBox.addView(progRow, LinearLayout.LayoutParams(
            ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT
        ).apply { topMargin = dp(4) })
        missingCard.addView(missingProgressBox, LinearLayout.LayoutParams(
            ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT
        ).apply { topMargin = dp(12) })

        missingActionBtn = TextView(this).apply {
            text = "Download & Translate"
            textSize = 14f
            setTypeface(Typeface.DEFAULT_BOLD)
            setTextColor(AppPalette.WHITE)
            gravity = Gravity.CENTER
            background = roundedRect(AppPalette.COBALT, 21)
            setPadding(dp(16), dp(11), dp(16), dp(11))
            setOnClickListener { downloadMissingAndTranslate() }
        }
        missingCard.addView(missingActionBtn, LinearLayout.LayoutParams(
            ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT
        ).apply { topMargin = dp(14) })
        col.addView(missingCard, LinearLayout.LayoutParams(
            ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT
        ).apply { topMargin = dp(14) })

        // Source Composer Card
        val inputCard = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            background = roundedRect(AppPalette.WHITE, 22, AppPalette.BORDER)
            elevation = dpF(2)
            setPadding(dp(18), dp(16), dp(18), dp(16))
        }
        val inputTopRow = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER_VERTICAL
        }
        srcLangTitle = TextView(this).apply {
            text = LangCatalog.displayName(sourceCode)
            textSize = 13.5f
            setTypeface(Typeface.DEFAULT_BOLD)
            setTextColor(AppPalette.TEXT_SECONDARY)
        }
        srcLangBadge = TextView(this).apply {
            text = sourceCode.uppercase(Locale.US)
            textSize = 10.5f
            setTypeface(Typeface.DEFAULT_BOLD)
            setTextColor(AppPalette.COBALT)
            background = roundedRect(AppPalette.COBALT_SOFT, 6)
            setPadding(dp(6), dp(2), dp(6), dp(2))
        }
        val sampleChip = TextView(this).apply {
            text = "Sample"
            textSize = 12f
            setTypeface(Typeface.DEFAULT_BOLD)
            setTextColor(AppPalette.TEXT_SECONDARY)
            background = roundedRect(AppPalette.CHIP_GRAY, 12)
            setPadding(dp(11), dp(5), dp(11), dp(5))
            setOnClickListener {
                inputEdit.setText(LangCatalog.samples[sourceCode] ?: LangCatalog.samples["en"])
                resetCopyBadge()
            }
        }
        val clearWrap = FrameLayout(this).apply {
            background = roundedRect(AppPalette.CHIP_GRAY, 13)
            setOnClickListener {
                inputEdit.setText("")
                outputCard.visibility = View.GONE
                resetCopyBadge()
            }
        }
        clearWrap.addView(ImageView(this).apply {
            setImageDrawable(VectorIconDrawable(VectorGlyph.CLOSE, AppPalette.TEXT_MUTED, dp(13)))
        }, FrameLayout.LayoutParams(dp(13), dp(13), Gravity.CENTER))
        clearBtn = clearWrap

        inputTopRow.addView(srcLangTitle)
        inputTopRow.addView(srcLangBadge, LinearLayout.LayoutParams(
            ViewGroup.LayoutParams.WRAP_CONTENT, ViewGroup.LayoutParams.WRAP_CONTENT
        ).apply { marginStart = dp(8) })
        inputTopRow.addView(View(this), LinearLayout.LayoutParams(0, 1, 1f))
        inputTopRow.addView(sampleChip)
        inputTopRow.addView(clearWrap, LinearLayout.LayoutParams(dp(26), dp(26)).apply { marginStart = dp(8) })
        inputCard.addView(inputTopRow)

        inputEdit = EditText(this).apply {
            hint = "Enter text to translate offline…"
            setHintTextColor(AppPalette.TEXT_HINT)
            setTextColor(AppPalette.TEXT_PRIMARY)
            minLines = 4
            gravity = Gravity.TOP or Gravity.START
            background = null
            inputType = InputType.TYPE_CLASS_TEXT or InputType.TYPE_TEXT_FLAG_MULTI_LINE
            setText(LangCatalog.samples["zh"])
            textSize = 18.5f
            setLineSpacing(dpF(4), 1f)
            setPadding(0, dp(12), 0, dp(12))
            addTextChangedListener(object : TextWatcher {
                override fun beforeTextChanged(s: CharSequence?, st: Int, c: Int, a: Int) {}
                override fun onTextChanged(s: CharSequence?, st: Int, b: Int, c: Int) {}
                override fun afterTextChanged(s: Editable?) {
                    clearBtn.visibility = if (s.isNullOrEmpty()) View.GONE else View.VISIBLE
                }
            })
        }
        inputCard.addView(inputEdit)

        inputCard.addView(View(this).apply {
            setBackgroundColor(AppPalette.DIVIDER)
        }, LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, dp(1)).apply { bottomMargin = dp(12) })

        val inputFooter = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER_VERTICAL
        }
        routePill = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER_VERTICAL
            background = roundedRect(AppPalette.AMBER_SOFT, 12)
            setPadding(dp(10), dp(5), dp(10), dp(5))
        }
        routeDot = dotView(AppPalette.AMBER_SOLID)
        routeLabel = TextView(this).apply {
            text = "Starting…"
            textSize = 12f
            setTypeface(Typeface.DEFAULT_BOLD)
            setTextColor(AppPalette.AMBER)
        }
        routePill.addView(routeDot)
        routePill.addView(routeLabel)

        translateBtn = TextView(this).apply {
            text = "Translate"
            textSize = 14f
            setTypeface(Typeface.DEFAULT_BOLD)
            setTextColor(AppPalette.WHITE)
            gravity = Gravity.CENTER
            background = roundedRect(AppPalette.COBALT, 20)
            elevation = dpF(3)
            setPadding(dp(22), dp(10), dp(22), dp(10))
            setOnClickListener {
                if (translateJob?.isActive == true) {
                    translateJob?.cancel()
                } else {
                    runTranslation()
                }
            }
        }
        inputFooter.addView(routePill)
        inputFooter.addView(View(this), LinearLayout.LayoutParams(0, 1, 1f))
        inputFooter.addView(translateBtn)
        inputCard.addView(inputFooter)
        col.addView(inputCard, LinearLayout.LayoutParams(
            ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT
        ).apply { topMargin = dp(14) })

        // Hero Translation Output Card
        outputCard = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            background = roundedRect(AppPalette.OUTPUT_BG, 22, AppPalette.OUTPUT_BORDER)
            elevation = dpF(2)
            setPadding(dp(18), dp(16), dp(18), dp(18))
            visibility = View.GONE
        }
        val outTop = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER_VERTICAL
        }
        outputLangText = TextView(this).apply {
            textSize = 13.5f
            setTypeface(Typeface.DEFAULT_BOLD)
            setTextColor(AppPalette.COBALT)
        }
        outputMetaChip = TextView(this).apply {
            textSize = 11f
            setTypeface(Typeface.DEFAULT_BOLD)
            setTextColor(AppPalette.COBALT)
            background = roundedRect(0xFFE5EFFF.toInt(), 10)
            setPadding(dp(8), dp(3), dp(8), dp(3))
        }
        copyChip = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER_VERTICAL
            background = roundedRect(0xFFE5EFFF.toInt(), 12)
            setPadding(dp(10), dp(5), dp(10), dp(5))
            setOnClickListener {
                val cm = getSystemService(Context.CLIPBOARD_SERVICE) as ClipboardManager
                cm.setPrimaryClip(ClipData.newPlainText("translation", outputText.text))
                copyChip.background = roundedRect(AppPalette.EMERALD_SOFT, 12)
                copyIcon.setImageDrawable(VectorIconDrawable(VectorGlyph.CHECK, AppPalette.EMERALD, dp(14)))
                copyLabel.text = "Copied"
                copyLabel.setTextColor(AppPalette.EMERALD)
                Toast.makeText(this@MainActivity, "Copied to clipboard", Toast.LENGTH_SHORT).show()
            }
        }
        copyIcon = ImageView(this).apply {
            setImageDrawable(VectorIconDrawable(VectorGlyph.COPY, AppPalette.COBALT, dp(14)))
        }
        copyLabel = TextView(this).apply {
            text = "Copy"
            textSize = 12f
            setTypeface(Typeface.DEFAULT_BOLD)
            setTextColor(AppPalette.COBALT)
            setPadding(dp(4), 0, 0, 0)
        }
        copyChip.addView(copyIcon, LinearLayout.LayoutParams(dp(14), dp(14)))
        copyChip.addView(copyLabel)

        outTop.addView(outputLangText)
        outTop.addView(outputMetaChip, LinearLayout.LayoutParams(
            ViewGroup.LayoutParams.WRAP_CONTENT, ViewGroup.LayoutParams.WRAP_CONTENT
        ).apply { marginStart = dp(8) })
        outTop.addView(View(this), LinearLayout.LayoutParams(0, 1, 1f))
        outTop.addView(copyChip)

        outputText = TextView(this).apply {
            textSize = 19.5f
            setTextColor(AppPalette.TEXT_PRIMARY)
            setLineSpacing(dpF(5), 1f)
            setTextIsSelectable(true)
            setPadding(0, dp(12), 0, dp(2))
        }
        outputCard.addView(outTop)
        outputCard.addView(outputText)
        col.addView(outputCard, LinearLayout.LayoutParams(
            ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT
        ).apply { topMargin = dp(14) })

        statusLine = TextView(this).apply {
            textSize = 12f
            setTextColor(AppPalette.TEXT_MUTED)
            setPadding(dp(4), dp(10), dp(4), 0)
        }
        col.addView(statusLine)

        scroll.addView(col)
        return scroll
    }

    private fun buildModelsTab(): View {
        val col = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            setPadding(dp(16), dp(6), dp(16), dp(8))
        }

        // Gradient Storage Hero Card
        val heroCard = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            background = gradientRect(
                intArrayOf(AppPalette.COBALT_DEEP, AppPalette.COBALT, AppPalette.COBALT_LIGHT),
                22
            )
            elevation = dpF(5)
            setPadding(dp(18), dp(16), dp(18), dp(18))
        }
        val heroTop = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER_VERTICAL
        }
        val heroCaption = TextView(this).apply {
            text = "ON-DEVICE STORAGE"
            textSize = 11f
            letterSpacing = 0.08f
            setTypeface(Typeface.DEFAULT_BOLD)
            setTextColor(0xFFCFE0FF.toInt())
        }
        val reclaimChip = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER_VERTICAL
            background = roundedRect(0x28FFFFFF, 14)
            setPadding(dp(10), dp(5), dp(10), dp(5))
            setOnClickListener { reclaimCacheAsync() }
        }
        reclaimChip.addView(ImageView(this).apply {
            setImageDrawable(VectorIconDrawable(VectorGlyph.CLEAN, AppPalette.WHITE, dp(13)))
        }, LinearLayout.LayoutParams(dp(13), dp(13)).apply { marginEnd = dp(5) })
        reclaimChip.addView(TextView(this).apply {
            text = "Free Cache"
            textSize = 12f
            setTypeface(Typeface.DEFAULT_BOLD)
            setTextColor(AppPalette.WHITE)
        })
        heroTop.addView(heroCaption, LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.WRAP_CONTENT, 1f))
        heroTop.addView(reclaimChip)
        heroCard.addView(heroTop)

        val heroBottom = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.BOTTOM
        }
        heroCountText = TextView(this).apply {
            text = "0"
            textSize = 30f
            setTypeface(Typeface.DEFAULT_BOLD)
            setTextColor(AppPalette.WHITE)
        }
        heroTotalText = TextView(this).apply {
            text = " / 115 packs"
            textSize = 14f
            setTextColor(0xFFDBEAFE.toInt())
            setPadding(0, 0, 0, dp(4))
        }
        heroSizeChip = TextView(this).apply {
            text = "0 KB"
            textSize = 13.5f
            setTypeface(Typeface.DEFAULT_BOLD)
            setTextColor(AppPalette.WHITE)
            background = roundedRect(0x24FFFFFF, 14)
            setPadding(dp(12), dp(6), dp(12), dp(6))
        }
        heroBottom.addView(heroCountText)
        heroBottom.addView(heroTotalText, LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.WRAP_CONTENT, 1f))
        heroBottom.addView(heroSizeChip)
        heroCard.addView(heroBottom, LinearLayout.LayoutParams(
            ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT
        ).apply { topMargin = dp(12) })
        col.addView(heroCard)

        // Pill Search Bar
        val searchBox = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER_VERTICAL
            background = roundedRect(AppPalette.WHITE, 22, AppPalette.BORDER)
            setPadding(dp(14), dp(2), dp(14), dp(2))
        }
        searchBox.addView(ImageView(this).apply {
            setImageDrawable(VectorIconDrawable(VectorGlyph.SEARCH, AppPalette.TEXT_HINT, dp(17)))
        }, LinearLayout.LayoutParams(dp(17), dp(17)).apply { marginEnd = dp(8) })
        val searchInput = EditText(this).apply {
            hint = "Search language (e.g. 中文, ja, es)"
            setHintTextColor(AppPalette.TEXT_HINT)
            setTextColor(AppPalette.TEXT_PRIMARY)
            textSize = 14f
            background = null
            setSingleLine(true)
            setPadding(0, dp(10), 0, dp(10))
            addTextChangedListener(object : TextWatcher {
                override fun beforeTextChanged(s: CharSequence?, st: Int, c: Int, a: Int) {}
                override fun onTextChanged(s: CharSequence?, st: Int, b: Int, c: Int) {}
                override fun afterTextChanged(s: Editable?) {
                    searchQuery = s?.toString()?.trim()?.lowercase(Locale.US) ?: ""
                    refreshModelsList()
                }
            })
        }
        searchBox.addView(searchInput, LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.WRAP_CONTENT, 1f))
        col.addView(searchBox, LinearLayout.LayoutParams(
            ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT
        ).apply { topMargin = dp(12) })

        // True Segmented Control
        val segmentTrack = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            background = roundedRect(AppPalette.SEGMENT_TRACK, 14)
            setPadding(dp(4), dp(4), dp(4), dp(4))
        }
        filterAllBtn = TextView(this).apply {
            text = "All Packs"
            textSize = 13f
            gravity = Gravity.CENTER
            setPadding(dp(8), dp(8), dp(8), dp(8))
            setOnClickListener {
                onlyDownloaded = false
                refreshModelsList()
            }
        }
        filterDoneBtn = TextView(this).apply {
            text = "Downloaded"
            textSize = 13f
            gravity = Gravity.CENTER
            setPadding(dp(8), dp(8), dp(8), dp(8))
            setOnClickListener {
                onlyDownloaded = true
                refreshModelsList()
            }
        }
        val segLp = LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.WRAP_CONTENT, 1f)
        segmentTrack.addView(filterAllBtn, segLp)
        segmentTrack.addView(filterDoneBtn, segLp)
        col.addView(segmentTrack, LinearLayout.LayoutParams(
            ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT
        ).apply { topMargin = dp(10) })

        // Empty State View
        emptyStateView = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            gravity = Gravity.CENTER
            visibility = View.GONE
            setPadding(dp(24), dp(36), dp(24), dp(36))
        }
        val emptyCircle = FrameLayout(this).apply {
            background = roundedRect(AppPalette.COBALT_SOFT, 28)
        }
        emptyCircle.addView(ImageView(this).apply {
            setImageDrawable(VectorIconDrawable(VectorGlyph.DOWNLOAD, AppPalette.COBALT, dp(26)))
        }, FrameLayout.LayoutParams(dp(26), dp(26), Gravity.CENTER))
        emptyTitle = TextView(this).apply {
            text = "No offline packs yet"
            textSize = 16f
            setTypeface(Typeface.DEFAULT_BOLD)
            setTextColor(AppPalette.TEXT_PRIMARY)
            setPadding(0, dp(12), 0, dp(4))
        }
        emptySub = TextView(this).apply {
            text = "Switch to All Packs to download languages for offline translation."
            textSize = 13f
            gravity = Gravity.CENTER
            setTextColor(AppPalette.TEXT_MUTED)
        }
        emptyStateView.addView(emptyCircle, LinearLayout.LayoutParams(dp(56), dp(56)))
        emptyStateView.addView(emptyTitle)
        emptyStateView.addView(emptySub)
        col.addView(emptyStateView, LinearLayout.LayoutParams(
            ViewGroup.LayoutParams.MATCH_PARENT, 0, 1f
        ))

        modelsAdapter = ModelListAdapter()
        modelsListView = ListView(this).apply {
            adapter = modelsAdapter
            divider = null
            dividerHeight = dp(10)
            isVerticalScrollBarEnabled = false
            setPadding(0, dp(10), 0, dp(12))
            clipToPadding = false
        }
        col.addView(modelsListView, LinearLayout.LayoutParams(
            ViewGroup.LayoutParams.MATCH_PARENT, 0, 1f
        ))
        return col
    }

    private fun updateSourceHeading() {
        srcLangTitle.text = LangCatalog.displayName(sourceCode)
        srcLangBadge.text = sourceCode.uppercase(Locale.US)
    }

    private fun resetCopyBadge() {
        copyChip.background = roundedRect(0xFFE5EFFF.toInt(), 12)
        copyIcon.setImageDrawable(VectorIconDrawable(VectorGlyph.COPY, AppPalette.COBALT, dp(14)))
        copyLabel.text = "Copy"
        copyLabel.setTextColor(AppPalette.COBALT)
    }

    private fun selectTab(index: Int) {
        currentTab = index
        headerTitle.text = if (index == 0) "Translate" else "Offline Models"
        translateContainer.visibility = if (index == 0) View.VISIBLE else View.GONE
        modelsContainer.visibility = if (index == 1) View.VISIBLE else View.GONE

        val tActive = index == 0
        navTranslatePill.background = if (tActive) roundedRect(AppPalette.COBALT_SOFT, 15) else null
        navTranslateIcon.setImageDrawable(VectorIconDrawable(
            VectorGlyph.TRANSLATE, if (tActive) AppPalette.COBALT else AppPalette.TEXT_MUTED, dp(20)
        ))
        navTranslateLabel.setTextColor(if (tActive) AppPalette.COBALT else AppPalette.TEXT_MUTED)
        navTranslateLabel.setTypeface(if (tActive) Typeface.DEFAULT_BOLD else Typeface.DEFAULT)

        val mActive = index == 1
        navModelsPill.background = if (mActive) roundedRect(AppPalette.COBALT_SOFT, 15) else null
        navModelsIcon.setImageDrawable(VectorIconDrawable(
            VectorGlyph.DOWNLOAD, if (mActive) AppPalette.COBALT else AppPalette.TEXT_MUTED, dp(20)
        ))
        navModelsLabel.setTextColor(if (mActive) AppPalette.COBALT else AppPalette.TEXT_MUTED)
        navModelsLabel.setTypeface(if (mActive) Typeface.DEFAULT_BOLD else Typeface.DEFAULT)

        if (mActive) refreshModelsList()
    }

    private fun bootstrap() {
        scope.launch {
            runCatching {
                catalogBytes = assets.open("mobile.bin").use { it.readBytes() }
                val jsonText = assets.open("downloads.json").bufferedReader(Charsets.UTF_8).use { it.readText() }
                parseManifest(jsonText)

                val modelStore = ModelStore(File(noBackupFilesDir, "translations-models"), pruneStaleOnOpen = true)
                store = modelStore
                syncInstalledSets()

                engine = TranslationEngine.open(
                    catalog = catalogBytes,
                    installed = modelStore.installations(),
                    profile = TranslationEngine.MobileProfile.STANDARD
                )
            }.onSuccess {
                runOnUiThread {
                    refreshModelsList()
                    refreshRouteAsync()
                }
            }.onFailure { err ->
                runOnUiThread {
                    setRouteChip("Init error", AppPalette.ROSE, AppPalette.ROSE_SOFT)
                    statusLine.text = "Initialization failed: ${err.message}"
                }
            }
        }
    }

    private fun parseManifest(raw: String) {
        val root = JSONObject(raw)
        baseUrl = root.getString("baseUrl")
        val arr = root.getJSONArray("models")
        val list = ArrayList<DownloadModelSpec>(arr.length())
        for (i in 0 until arr.length()) {
            val m = arr.getJSONObject(i)
            val filesArr = m.getJSONArray("files")
            val files = ArrayList<DownloadFileSpec>(filesArr.length())
            for (j in 0 until filesArr.length()) {
                val f = filesArr.getJSONObject(j)
                files.add(DownloadFileSpec(
                    name = f.getString("name"),
                    path = f.getString("path"),
                    size = f.getLong("size"),
                    sha256 = LangCatalog.hexToBytes(f.getString("sha256"))
                ))
            }
            val hex = m.getString("content")
            list.add(DownloadModelSpec(
                contentHex = hex,
                contentBytes = LangCatalog.hexToBytes(hex),
                source = m.getString("source"),
                target = m.getString("target"),
                version = m.getString("version"),
                architecture = m.getString("architecture"),
                totalBytes = m.getLong("totalBytes"),
                files = files
            ))
        }
        allModels = list
        modelByHex = list.associateBy { it.contentHex }
    }

    private fun syncInstalledSets() {
        val s = store ?: return
        synchronized(installedHex) {
            installedHex.clear()
            corruptHex.clear()
            for (inst in s.installations()) {
                val hex = LangCatalog.bytesToHex(inst.content)
                if (inst.health == TranslationEngine.Health.CORRUPT) corruptHex.add(hex)
                else if (inst.health == TranslationEngine.Health.VERIFIED) installedHex.add(hex)
            }
        }
    }

    private fun setRouteChip(label: String, fg: Int, bg: Int) {
        routeLabel.text = label
        routeLabel.setTextColor(fg)
        routeDot.background = roundedRect(fg, 7)
        routePill.background = roundedRect(bg, 12)
    }

    private fun refreshRouteAsync() {
        val eng = engine ?: return
        val src = sourceCode
        val dst = targetCode
        scope.launch {
            try {
                eng.resolve(src, dst).use { plan ->
                    runOnUiThread {
                        missingKeys = emptyList()
                        repairKeys = emptyList()
                        when (plan.route) {
                            TranslationPlan.Route.IDENTITY ->
                                setRouteChip("Same language", AppPalette.TEXT_SECONDARY, AppPalette.CHIP_GRAY)
                            TranslationPlan.Route.DIRECT ->
                                setRouteChip("Direct · Offline", AppPalette.EMERALD, AppPalette.EMERALD_SOFT)
                            TranslationPlan.Route.PIVOT ->
                                setRouteChip("Pivot · Offline", AppPalette.INDIGO, AppPalette.INDIGO_SOFT)
                        }
                        updateMissingCard()
                    }
                }
            } catch (err: EngineError) {
                if (err.code == 26) {
                    val keys = err.missing.map(LangCatalog::bytesToHex)
                    runOnUiThread {
                        missingKeys = keys
                        repairKeys = emptyList()
                        setRouteChip("Download required", AppPalette.AMBER, AppPalette.AMBER_SOFT)
                        updateMissingCard()
                    }
                } else if (err.code == 19) {
                    store?.markCorrupt(err.repair)
                    syncInstalledSets()
                    val keys = err.repair.map(LangCatalog::bytesToHex)
                    runOnUiThread {
                        missingKeys = emptyList()
                        repairKeys = keys
                        setRouteChip("Repair required", AppPalette.AMBER, AppPalette.AMBER_SOFT)
                        updateMissingCard()
                        refreshModelsList()
                    }
                } else {
                    runOnUiThread {
                        setRouteChip("Unavailable", AppPalette.ROSE, AppPalette.ROSE_SOFT)
                        statusLine.text = err.message ?: ""
                    }
                }
            }
        }
    }

    private fun updateMissingCard() {
        val keys = if (repairKeys.isNotEmpty()) repairKeys else missingKeys
        val canTranslate = engine != null && keys.isEmpty()
        translateBtn.alpha = if (canTranslate || translateJob?.isActive == true) 1f else 0.42f
        if (keys.isEmpty()) {
            missingCard.visibility = View.GONE
            return
        }
        missingCard.visibility = View.VISIBLE
        val total = keys.mapNotNull { modelByHex[it]?.totalBytes }.sum()
        val isRepair = repairKeys.isNotEmpty()
        missingIconWrap.background = roundedRect(if (isRepair) AppPalette.AMBER_SOLID else AppPalette.COBALT, 12)
        missingTitle.text = if (isRepair) "Offline Pack Needs Repair" else "Offline Pack Required"
        missingSub.text = if (isRepair) {
            "${keys.size} pack damaged · Re-download to restore"
        } else {
            "${keys.size} ${if (keys.size > 1) "packs (via English)" else "pack"} · ${LangCatalog.formatBytes(total)}"
        }
        val active = synchronized(downloadProgress) { keys.mapNotNull { downloadProgress[it] } }
        if (active.isNotEmpty()) {
            val pct = active.sum() / keys.size
            missingProgressBox.visibility = View.VISIBLE
            missingProgress.progress = pct
            missingProgressText.text = "Downloading & verifying ($pct%)…"
            missingActionBtn.visibility = View.GONE
        } else {
            missingProgressBox.visibility = View.GONE
            missingActionBtn.visibility = View.VISIBLE
            missingActionBtn.text = if (isRepair) "Repair & Translate" else "Download & Translate"
            missingActionBtn.background = roundedRect(if (isRepair) AppPalette.AMBER_SOLID else AppPalette.COBALT, 21)
        }
    }

    private fun swapLanguages() {
        suppressSpinnerEvents = true
        val prevSrcIdx = srcSpinner.selectedItemPosition
        val prevDstIdx = dstSpinner.selectedItemPosition
        srcSpinner.setSelection(prevDstIdx)
        dstSpinner.setSelection(prevSrcIdx)
        sourceCode = LangCatalog.featured[prevDstIdx].first
        targetCode = LangCatalog.featured[prevSrcIdx].first
        suppressSpinnerEvents = false
        updateSourceHeading()
        resetCopyBadge()
        if (outputCard.visibility == View.VISIBLE && outputText.text.isNotBlank()) {
            inputEdit.setText(outputText.text)
            outputCard.visibility = View.GONE
        } else {
            LangCatalog.samples[sourceCode]?.let { inputEdit.setText(it) }
        }
        refreshRouteAsync()
    }

    private fun setTranslatingUi(active: Boolean) {
        translateBtn.text = if (active) "Stop" else "Translate"
        translateBtn.background = roundedRect(if (active) AppPalette.ROSE else AppPalette.COBALT, 20)
        translateBtn.alpha = 1f
    }

    private fun runTranslation() {
        val eng = engine ?: return
        val text = inputEdit.text?.toString() ?: return
        if (text.isBlank()) return
        val src = sourceCode
        val dst = targetCode
        translateJob?.cancel()
        resetCopyBadge()
        setTranslatingUi(true)
        statusLine.text = ""
        translateJob = scope.launch {
            try {
                eng.resolve(src, dst).use { plan ->
                    val t0 = System.nanoTime()
                    val row = eng.translate(text, plan)
                    val ms = (System.nanoTime() - t0) / 1e6
                    val routeTag = when (plan.route) {
                        TranslationPlan.Route.IDENTITY -> "Identity"
                        TranslationPlan.Route.DIRECT -> "Direct"
                        TranslationPlan.Route.PIVOT -> "Pivot"
                    }
                    runOnUiThread {
                        outputLangText.text = LangCatalog.displayName(dst)
                        outputMetaChip.text = String.format(Locale.US, "%.1f ms · %s", ms, routeTag)
                        outputText.text = row.text
                        outputCard.visibility = View.VISIBLE
                        setTranslatingUi(false)
                    }
                }
            } catch (_: CancellationException) {
                runOnUiThread {
                    statusLine.text = "Translation cancelled"
                    setTranslatingUi(false)
                }
            } catch (err: EngineError) {
                if (err.code == 26 || err.code == 19) {
                    refreshRouteAsync()
                }
                runOnUiThread {
                    statusLine.text = err.message ?: "Error ${err.code}"
                    setTranslatingUi(false)
                }
            } catch (err: Throwable) {
                runOnUiThread {
                    statusLine.text = "Translation failed: ${err.message}"
                    setTranslatingUi(false)
                }
            }
        }
    }

    private fun downloadMissingAndTranslate() {
        val keys = if (repairKeys.isNotEmpty()) repairKeys else missingKeys
        if (keys.isEmpty()) return
        scope.launch {
            for (hex in keys) {
                val job = synchronized(downloadJobs) {
                    downloadJobs[hex]?.takeIf { it.isActive } ?: scope.launch {
                        downloadModelBlocking(hex)
                    }.also { downloadJobs[hex] = it }
                }
                job.join()
                val ok = synchronized(installedHex) { installedHex.contains(hex) }
                if (!ok) break
            }
            refreshRouteAsync()
            val ready = synchronized(installedHex) { keys.all { installedHex.contains(it) } }
            if (ready) {
                runOnUiThread {
                    if (inputEdit.text?.isNotBlank() == true) runTranslation()
                }
            }
        }
    }

    private fun startDownload(hex: String) {
        synchronized(downloadJobs) {
            if (downloadJobs[hex]?.isActive == true) return
            downloadJobs[hex] = scope.launch {
                downloadModelBlocking(hex)
                refreshRouteAsync()
            }
        }
    }

    private fun cancelDownload(hex: String) {
        synchronized(downloadJobs) {
            downloadJobs.remove(hex)?.cancel()
        }
        synchronized(downloadProgress) { downloadProgress.remove(hex) }
        runOnUiThread {
            updateMissingCard()
            refreshModelsList()
        }
    }

    private suspend fun downloadModelBlocking(hex: String): Boolean {
        val spec = modelByHex[hex] ?: return false
        val modelStore = store ?: return false
        val eng = engine ?: return false
        synchronized(downloadProgress) { downloadProgress[hex] = 1 }
        runOnUiThread {
            updateMissingCard()
            refreshModelsList()
        }

        var staging: File? = null
        return try {
            val stg = modelStore.stagingDirectory(spec.contentBytes)
            staging = stg
            val expectedDigests = LinkedHashMap<String, ByteArray>(spec.files.size)
            var completedBytes = 0L
            val totalBytes = spec.totalBytes.coerceAtLeast(1L)

            for (fileSpec in spec.files) {
                currentCoroutineContext().ensureActive()
                val dest = File(stg, fileSpec.name)
                val conn = (URL("$baseUrl/${fileSpec.path}").openConnection() as HttpURLConnection).apply {
                    connectTimeout = 20_000
                    readTimeout = 120_000
                    requestMethod = "GET"
                }
                try {
                    val code = conn.responseCode
                    if (code !in 200..299) {
                        throw IllegalStateException("HTTP $code downloading ${fileSpec.name}")
                    }
                    GZIPInputStream(conn.inputStream, 65_536).use { gz ->
                        FileOutputStream(dest).use { out ->
                            val buf = ByteArray(65_536)
                            var lastReported = -1
                            while (true) {
                                currentCoroutineContext().ensureActive()
                                val n = gz.read(buf)
                                if (n <= 0) break
                                out.write(buf, 0, n)
                                completedBytes += n
                                val pct = ((completedBytes * 99L) / totalBytes).toInt().coerceIn(1, 99)
                                if (pct != lastReported && (pct - lastReported >= 3 || pct == 99)) {
                                    lastReported = pct
                                    synchronized(downloadProgress) { downloadProgress[hex] = pct }
                                    runOnUiThread {
                                        updateMissingCard()
                                        modelsAdapter.notifyDataSetChanged()
                                    }
                                }
                            }
                            out.flush()
                        }
                    }
                } finally {
                    conn.disconnect()
                }
                expectedDigests[fileSpec.name] = fileSpec.sha256
            }
            currentCoroutineContext().ensureActive()
            modelStore.commit(spec.contentBytes, stg, expectedDigests)
            staging = null
            syncInstalledSets()
            eng.updateInventory(catalogBytes, modelStore.installations())
            runOnUiThread { statusLine.text = "Installed ${spec.pairTitle}" }
            true
        } catch (_: CancellationException) {
            staging?.deleteRecursively()
            runOnUiThread { statusLine.text = "Download cancelled" }
            false
        } catch (err: Throwable) {
            staging?.deleteRecursively()
            runOnUiThread { statusLine.text = "Download failed: ${err.message}" }
            false
        } finally {
            synchronized(downloadProgress) { downloadProgress.remove(hex) }
            synchronized(downloadJobs) { downloadJobs.remove(hex) }
            runOnUiThread {
                updateMissingCard()
                refreshModelsList()
            }
        }
    }

    private fun deleteModelAsync(spec: DownloadModelSpec) {
        val modelStore = store ?: return
        val eng = engine ?: return
        scope.launch {
            runCatching {
                modelStore.remove(spec.contentBytes)
                syncInstalledSets()
                eng.updateInventory(catalogBytes, modelStore.installations())
                val rel = eng.unload(spec.contentBytes)
                if (rel != TranslationEngine.Release.DEFERRED) {
                    modelStore.reclaimUnused()
                }
            }.onSuccess {
                runOnUiThread {
                    statusLine.text = "Removed ${spec.pairTitle}"
                    refreshModelsList()
                    refreshRouteAsync()
                }
            }.onFailure { err ->
                runOnUiThread { statusLine.text = "Delete failed: ${err.message}" }
            }
        }
    }

    private fun reclaimCacheAsync() {
        val eng = engine ?: return
        scope.launch {
            runCatching {
                val trim = eng.handleTrimMemory(15)
                val swept = if (trim.deferred == 0L) (store?.reclaimUnused() ?: 0) else 0
                "Freed cache (deferred=${trim.deferred}, swept=$swept)"
            }.onSuccess { msg ->
                runOnUiThread {
                    statusLine.text = msg
                    Toast.makeText(this@MainActivity, msg, Toast.LENGTH_SHORT).show()
                }
            }
        }
    }

    private fun styleSegment(view: TextView, selected: Boolean) {
        view.background = if (selected) roundedRect(AppPalette.WHITE, 11) else null
        view.elevation = if (selected) dpF(2) else 0f
        view.setTextColor(if (selected) AppPalette.TEXT_PRIMARY else AppPalette.TEXT_MUTED)
        view.setTypeface(if (selected) Typeface.DEFAULT_BOLD else Typeface.DEFAULT)
    }

    private fun refreshModelsList() {
        val instCount: Int
        val usedBytes: Long
        synchronized(installedHex) {
            instCount = installedHex.size
            usedBytes = allModels.filter { installedHex.contains(it.contentHex) }.sumOf { it.totalBytes }
            filteredModels = allModels.filter { m ->
                if (onlyDownloaded && !installedHex.contains(m.contentHex) && !corruptHex.contains(m.contentHex)) {
                    return@filter false
                }
                if (searchQuery.isEmpty()) return@filter true
                m.source.lowercase(Locale.US).contains(searchQuery) ||
                    m.target.lowercase(Locale.US).contains(searchQuery) ||
                    m.pairTitle.lowercase(Locale.US).contains(searchQuery)
            }
        }
        headerBadgeDot.background = roundedRect(if (instCount > 0) AppPalette.EMERALD else AppPalette.COBALT, 7)
        headerBadgeText.text = if (instCount > 0) "$instCount Offline" else "On-Device"
        heroCountText.text = "$instCount"
        heroTotalText.text = " / ${allModels.size} packs"
        heroSizeChip.text = LangCatalog.formatBytes(usedBytes)
        filterAllBtn.text = "All Packs (${allModels.size})"
        filterDoneBtn.text = "Downloaded ($instCount)"
        styleSegment(filterAllBtn, !onlyDownloaded)
        styleSegment(filterDoneBtn, onlyDownloaded)

        if (filteredModels.isEmpty()) {
            emptyStateView.visibility = View.VISIBLE
            modelsListView.visibility = View.GONE
            emptyTitle.text = if (onlyDownloaded) "No offline packs yet" else "No matching languages"
            emptySub.text = if (onlyDownloaded) {
                "Switch to All Packs to download languages for offline translation."
            } else {
                "Try searching by language name or code such as zh, ja, or es."
            }
        } else {
            emptyStateView.visibility = View.GONE
            modelsListView.visibility = View.VISIBLE
        }
        modelsAdapter.notifyDataSetChanged()
    }

    private inner class ModelListAdapter : BaseAdapter() {
        override fun getCount(): Int = filteredModels.size
        override fun getItem(pos: Int): Any = filteredModels[pos]
        override fun getItemId(pos: Int): Long = pos.toLong()

        override fun getView(pos: Int, convertView: View?, parent: ViewGroup?): View {
            val row = (convertView as? LinearLayout) ?: LinearLayout(this@MainActivity).apply {
                orientation = LinearLayout.HORIZONTAL
                gravity = Gravity.CENTER_VERTICAL
                background = roundedRect(AppPalette.WHITE, 18, AppPalette.BORDER)
                elevation = dpF(1)
                setPadding(dp(14), dp(14), dp(14), dp(14))

                // Left Monogram / Installed Badge
                val badge = FrameLayout(this@MainActivity)
                val badgeCheck = ImageView(this@MainActivity).apply {
                    setImageDrawable(VectorIconDrawable(VectorGlyph.CHECK, AppPalette.EMERALD, dp(20)))
                    visibility = View.GONE
                }
                val badgeCodes = LinearLayout(this@MainActivity).apply {
                    orientation = LinearLayout.VERTICAL
                    gravity = Gravity.CENTER
                }
                val badgeSrc = TextView(this@MainActivity).apply {
                    textSize = 10.5f
                    setTypeface(Typeface.DEFAULT_BOLD)
                    setTextColor(AppPalette.COBALT)
                    gravity = Gravity.CENTER
                }
                val badgeDst = TextView(this@MainActivity).apply {
                    textSize = 9.5f
                    setTextColor(AppPalette.TEXT_MUTED)
                    gravity = Gravity.CENTER
                }
                badgeCodes.addView(badgeSrc)
                badgeCodes.addView(badgeDst)
                badge.addView(badgeCodes, FrameLayout.LayoutParams(
                    ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.MATCH_PARENT, Gravity.CENTER
                ))
                badge.addView(badgeCheck, FrameLayout.LayoutParams(dp(20), dp(20), Gravity.CENTER))

                // Middle Title + Meta + Progress
                val mid = LinearLayout(this@MainActivity).apply { orientation = LinearLayout.VERTICAL }
                val title = TextView(this@MainActivity).apply {
                    textSize = 15f
                    setTypeface(Typeface.DEFAULT_BOLD)
                    setTextColor(AppPalette.TEXT_PRIMARY)
                    maxLines = 1
                    ellipsize = TextUtils.TruncateAt.END
                }
                val sub = TextView(this@MainActivity).apply {
                    textSize = 12f
                    setTextColor(AppPalette.TEXT_MUTED)
                }
                val bar = ProgressBar(this@MainActivity, null, android.R.attr.progressBarStyleHorizontal).apply {
                    max = 100
                    visibility = View.GONE
                }
                mid.addView(title)
                mid.addView(sub, LinearLayout.LayoutParams(
                    ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT
                ).apply { topMargin = dp(2) })
                mid.addView(bar, LinearLayout.LayoutParams(
                    ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT
                ).apply { topMargin = dp(4) })

                // Right Action Pill / Icon Button
                val actionText = TextView(this@MainActivity).apply {
                    textSize = 12.5f
                    setTypeface(Typeface.DEFAULT_BOLD)
                    gravity = Gravity.CENTER
                }
                val actionCircle = FrameLayout(this@MainActivity)
                val actionIcon = ImageView(this@MainActivity)
                actionCircle.addView(actionIcon, FrameLayout.LayoutParams(dp(16), dp(16), Gravity.CENTER))

                addView(badge, LinearLayout.LayoutParams(dp(42), dp(42)).apply { marginEnd = dp(12) })
                addView(mid, LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.WRAP_CONTENT, 1f).apply {
                    marginEnd = dp(10)
                })
                addView(actionText)
                addView(actionCircle, LinearLayout.LayoutParams(dp(34), dp(34)))
                tag = arrayOf(badge, badgeCheck, badgeCodes, badgeSrc, badgeDst, title, sub, bar, actionText, actionCircle, actionIcon)
            }

            val spec = filteredModels[pos]
            @Suppress("UNCHECKED_CAST")
            val refs = row.tag as Array<View>
            val badge = refs[0] as FrameLayout
            val badgeCheck = refs[1] as ImageView
            val badgeCodes = refs[2] as LinearLayout
            val badgeSrc = refs[3] as TextView
            val badgeDst = refs[4] as TextView
            val title = refs[5] as TextView
            val sub = refs[6] as TextView
            val bar = refs[7] as ProgressBar
            val actionText = refs[8] as TextView
            val actionCircle = refs[9] as FrameLayout
            val actionIcon = refs[10] as ImageView

            val isInstalled: Boolean
            val isCorrupt: Boolean
            val pct: Int?
            synchronized(installedHex) {
                isInstalled = installedHex.contains(spec.contentHex)
                isCorrupt = corruptHex.contains(spec.contentHex)
            }
            synchronized(downloadProgress) { pct = downloadProgress[spec.contentHex] }

            badge.background = roundedRect(if (isInstalled) AppPalette.EMERALD_SOFT else AppPalette.COBALT_SOFT, 13)
            badgeCheck.visibility = if (isInstalled) View.VISIBLE else View.GONE
            badgeCodes.visibility = if (isInstalled) View.GONE else View.VISIBLE
            badgeSrc.text = spec.source.uppercase(Locale.US)
            badgeDst.text = spec.target.uppercase(Locale.US)

            title.text = spec.pairTitle
            val statusStr = when {
                pct != null -> " · $pct%"
                isCorrupt -> " · Repair"
                isInstalled -> " · Installed"
                else -> ""
            }
            sub.text = "${LangCatalog.formatBytes(spec.totalBytes)} · ${spec.architecture}$statusStr"

            if (pct != null) {
                bar.visibility = View.VISIBLE
                bar.progress = pct
                actionText.visibility = View.GONE
                actionCircle.visibility = View.VISIBLE
                actionCircle.background = roundedRect(AppPalette.ROSE_SOFT, 17)
                actionIcon.setImageDrawable(VectorIconDrawable(VectorGlyph.CLOSE, AppPalette.ROSE, dp(14)))
                actionCircle.setOnClickListener { cancelDownload(spec.contentHex) }
            } else {
                bar.visibility = View.GONE
                if (isCorrupt) {
                    actionCircle.visibility = View.GONE
                    actionText.visibility = View.VISIBLE
                    actionText.text = "Repair"
                    actionText.setTextColor(AppPalette.AMBER)
                    actionText.background = roundedRect(AppPalette.AMBER_SOFT, 16)
                    actionText.setPadding(dp(14), dp(7), dp(14), dp(7))
                    actionText.setOnClickListener { startDownload(spec.contentHex) }
                } else if (isInstalled) {
                    actionText.visibility = View.GONE
                    actionCircle.visibility = View.VISIBLE
                    actionCircle.background = roundedRect(AppPalette.ROSE_SOFT, 17)
                    actionIcon.setImageDrawable(VectorIconDrawable(VectorGlyph.TRASH, AppPalette.ROSE, dp(16)))
                    actionCircle.setOnClickListener { deleteModelAsync(spec) }
                } else {
                    actionCircle.visibility = View.GONE
                    actionText.visibility = View.VISIBLE
                    actionText.text = "Get"
                    actionText.setTextColor(AppPalette.COBALT)
                    actionText.background = roundedRect(AppPalette.COBALT_SOFT, 16)
                    actionText.setPadding(dp(18), dp(7), dp(18), dp(7))
                    actionText.setOnClickListener { startDownload(spec.contentHex) }
                }
            }
            return row
        }
    }

    override fun onTrimMemory(level: Int) {
        super.onTrimMemory(level)
        val eng = engine ?: return
        scope.launch {
            runCatching {
                val res = eng.handleTrimMemory(level)
                if (res.deferred == 0L) store?.reclaimUnused()
            }
        }
    }

    override fun onDestroy() {
        scope.cancel()
        engine?.close()
        engine = null
        super.onDestroy()
    }
}
