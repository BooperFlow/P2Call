package app.p2call

import android.app.PictureInPictureParams
import android.content.Intent
import android.content.pm.ActivityInfo
import android.content.pm.PackageManager
import android.content.res.Configuration
import android.media.AudioManager
import android.os.Build
import android.os.Bundle
import android.util.Rational
import android.view.View
import android.view.WindowManager
import android.webkit.WebView
import androidx.activity.OnBackPressedCallback
import androidx.activity.SystemBarStyle
import androidx.activity.enableEdgeToEdge
import androidx.activity.result.ActivityResultLauncher
import androidx.activity.result.contract.ActivityResultContracts
import androidx.core.view.ViewCompat
import androidx.core.view.WindowCompat
import androidx.core.view.WindowInsetsCompat
import androidx.core.view.WindowInsetsControllerCompat
import java.lang.ref.WeakReference

class MainActivity : TauriActivity() {
    private var webView: WebView? = null
    private lateinit var permissions: ActivityResultLauncher<Array<String>>
    private lateinit var screens: ActivityResultLauncher<Intent>
    private var onPermissions: ((Map<String, Boolean>) -> Unit)? = null
    private var onScreen: ((Int, Intent?) -> Unit)? = null

    /** Пропорции стрима, который останется в окошке, если приложение свернуть. */
    private var film: Rational? = null

    /** Поверх нас открыли выбор файла или разрешения: это не «свернули». */
    private var asking = false

    override fun onCreate(savedInstanceState: Bundle?) {
        val clear = android.graphics.Color.TRANSPARENT
        val bars = SystemBarStyle.auto(clear, clear)
        enableEdgeToEdge(bars, bars)
        super.onCreate(savedInstanceState)
        current = WeakReference(this)
        hideScreen()
        dress(Edges.last(this))

        permissions = registerForActivityResult(
            ActivityResultContracts.RequestMultiplePermissions(),
        ) { answer -> onPermissions.also { onPermissions = null }?.invoke(answer) }
        screens = registerForActivityResult(
            ActivityResultContracts.StartActivityForResult(),
        ) { answer -> onScreen.also { onScreen = null }?.invoke(answer.resultCode, answer.data) }

        keepClearOfSystemBars()
        onBackPressedDispatcher.addCallback(this, object : OnBackPressedCallback(true) {
            override fun handleOnBackPressed() = goBack()
        })
        if (savedInstanceState == null) Notifier.open(intent)
    }

    /** Страница не знает про вырез, жесты и клавиатуру — отступы даёт само окно. */
    private fun keepClearOfSystemBars() {
        val content = findViewById<View>(android.R.id.content)
        ViewCompat.setOnApplyWindowInsetsListener(content) { view, insets ->
            val space = insets.getInsets(
                WindowInsetsCompat.Type.systemBars() or
                    WindowInsetsCompat.Type.displayCutout() or
                    WindowInsetsCompat.Type.ime(),
            )
            view.setPadding(space.left, space.top, space.right, space.bottom)
            WindowInsetsCompat.CONSUMED
        }
    }

    override fun onWebViewCreate(webView: WebView) {
        super.onWebViewCreate(webView)
        this.webView = webView
        // Пока страница не готова, виден цвет прошлого раза.
        webView.setBackgroundColor(Edges.last(this).top)
        webView.isVerticalScrollBarEnabled = false
        webView.overScrollMode = View.OVER_SCROLL_NEVER
    }

    /** Сначала «назад» получает интерфейс: закрыть окно, вернуться к каналам. */
    private fun goBack() {
        val page = webView ?: return leaveToHome()
        val ask = "!window.dispatchEvent(new CustomEvent('p2call-back', { cancelable: true }))"
        page.evaluateJavascript(ask) { handled -> if (handled != "true") leaveToHome() }
    }

    /** Приложение уходит в фон, а не закрывается: разговор продолжается. */
    private fun leaveToHome() {
        if (!floatFilm()) moveTaskToBack(true)
    }

    // ------------------------------------------------------------------ стрим в окошке

    /** Какой стрим останется в окошке; `null` — никакой. */
    fun keepFilm(shape: Rational?) {
        film = shape
        if (!packageManager.hasSystemFeature(PackageManager.FEATURE_PICTURE_IN_PICTURE)) return
        runCatching { setPictureInPictureParams(filmLook()) }
        // Стрим кончился, а в окошке осталась бы пустота.
        if (shape == null && isInPictureInPictureMode) moveTaskToBack(true)
    }

    private fun filmLook() = PictureInPictureParams.Builder().apply {
        film?.let(::setAspectRatio)
        // С Android 12 окошко открывает сама система, и жест «домой» при этом плавный.
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) setAutoEnterEnabled(film != null)
    }.build()

    /** `false` — показывать нечего или окошки запрещены в настройках телефона. */
    private fun floatFilm(): Boolean {
        if (film == null) return false
        if (!packageManager.hasSystemFeature(PackageManager.FEATURE_PICTURE_IN_PICTURE)) return false
        return runCatching { enterPictureInPictureMode(filmLook()) }.getOrDefault(false)
    }

    override fun onUserLeaveHint() {
        super.onUserLeaveHint()
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.S && !asking) floatFilm()
    }

    override fun onPictureInPictureModeChanged(floats: Boolean, config: Configuration) {
        super.onPictureInPictureModeChanged(floats, config)
        if (floats) webView?.onResume()
        webView?.evaluateJavascript(
            "window.dispatchEvent(new CustomEvent('p2call-float', { detail: $floats }))", null,
        )
        tellVisible()
    }

    @Suppress("OVERRIDE_DEPRECATION")
    override fun startActivityForResult(intent: Intent, code: Int, options: Bundle?) {
        asking = true
        @Suppress("DEPRECATION")
        super.startActivityForResult(intent, code, options)
    }

    override fun onResume() {
        super.onResume()
        asking = false
    }

    override fun onPause() {
        super.onPause()
        // Для системы окошко — это окно на паузе, а странице засыпать рано.
        if (isInPictureInPictureMode) webView?.onResume()
    }

    override fun onStart() {
        super.onStart()
        if (isInPictureInPictureMode) webView?.onResume()
        started++
        tellVisible()
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        Notifier.open(intent)
    }

    override fun onStop() {
        started--
        tellVisible()
        webView?.onPause()
        super.onStop()
    }

    /**
     * Новое окно система показывает раньше, чем прячет прежнее, поэтому окна надо считать. В окошке
     * виден только стрим, а не переписка: о сообщениях надо сообщать, как из фона.
     */
    private fun tellVisible() {
        Notifier.visible(started > 0 && !isInPictureInPictureMode)
    }

    override fun onDestroy() {
        // Кто ждал ответа на запрос, получит отказ, а не повиснет.
        onPermissions.also { onPermissions = null }?.invoke(emptyMap())
        onScreen.also { onScreen = null }?.invoke(RESULT_CANCELED, null)
        if (current?.get() === this) current = null
        super.onDestroy()
    }

    fun askPermissions(names: List<String>, answer: (Map<String, Boolean>) -> Unit) {
        onPermissions = answer
        asking = true
        permissions.launch(names.toTypedArray())
    }

    fun askScreen(intent: Intent, answer: (Int, Intent?) -> Unit) {
        onScreen = answer
        screens.launch(intent)
    }

    /** В канале кнопки громкости меняют громкость разговора, а экран во время показа не гаснет. */
    fun onCall(active: Boolean, keepScreenOn: Boolean) {
        volumeControlStream =
            if (active) AudioManager.STREAM_VOICE_CALL else AudioManager.USE_DEFAULT_STREAM_TYPE
        val flag = WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON
        if (keepScreenOn) window.addFlags(flag) else window.clearFlags(flag)
    }

    /** Полосы системы — цвета приложения, а значки на них такие, чтобы их было видно. */
    internal fun dress(edges: Edges) {
        window.setBackgroundDrawable(edges)
        val bars = WindowCompat.getInsetsController(window, window.decorView)
        bars.isAppearanceLightStatusBars = edges.lightTop
        bars.isAppearanceLightNavigationBars = edges.lightBottom
    }

    /** Снимок экрана и список недавних покажут пустоту. */
    fun hideScreen() {
        val flag = WindowManager.LayoutParams.FLAG_SECURE
        if (secret) window.addFlags(flag) else window.clearFlags(flag)
    }

    /** Стрим на весь экран: без системных полос, а широкий — набок, как бы ни держали телефон. */
    fun fullScreen(on: Boolean, wide: Boolean) {
        val bars = WindowCompat.getInsetsController(window, window.decorView)
        bars.systemBarsBehavior =
            WindowInsetsControllerCompat.BEHAVIOR_SHOW_TRANSIENT_BARS_BY_SWIPE
        val all = WindowInsetsCompat.Type.systemBars()
        if (on) bars.hide(all) else bars.show(all)
        requestedOrientation = when {
            !on -> ActivityInfo.SCREEN_ORIENTATION_UNSPECIFIED
            wide -> ActivityInfo.SCREEN_ORIENTATION_SENSOR_LANDSCAPE
            else -> ActivityInfo.SCREEN_ORIENTATION_SENSOR_PORTRAIT
        }
    }

    companion object {
        /** Сколько окон приложения сейчас на экране. */
        private var started = 0

        /** Запрещены ли снимки экрана. */
        var secret = false

        var current: WeakReference<MainActivity>? = null
            private set
    }
}
