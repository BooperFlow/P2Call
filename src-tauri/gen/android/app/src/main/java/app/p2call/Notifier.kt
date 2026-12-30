package app.p2call

import android.Manifest
import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.graphics.BitmapFactory
import android.media.AudioAttributes
import android.media.RingtoneManager
import android.net.ConnectivityManager
import android.net.Network
import android.net.wifi.WifiManager
import android.os.Build
import android.os.PowerManager
import android.provider.Settings
import android.util.Log
import android.util.Rational
import androidx.core.app.NotificationCompat
import androidx.core.app.Person
import org.json.JSONObject
import java.util.UUID
import java.util.concurrent.Executors
import kotlin.concurrent.thread

/**
 * Уведомления о сообщениях и звонках. Что и когда показать, решает Rust (`src-tauri/src/notify`);
 * имена и сигнатуры методов здесь и там должны совпадать.
 */
object Notifier {
    private const val TAG = "P2Call.Notifier"
    private const val MESSAGES = "messages"
    private const val RINGS = "rings"
    private const val NOTIFICATION = 3

    private const val EXTRA_KEY = "key"
    private const val EXTRA_ACCEPT = "accept"
    private const val CHOICE_OPEN = 0
    private const val CHOICE_ACCEPT = 1
    private const val CHOICE_DECLINE = 2

    private lateinit var app: Context

    /**
     * Окно может открыть любое приложение, а «Ответить» включает микрофон. Поэтому такое
     * намерение принимается только со словом, которое знает лишь этот запуск.
     */
    private val secret = UUID.randomUUID().toString()

    /** Первым делом поднимает связь, и всё остальное ждёт её в этой очереди. */
    private val worker = Executors.newSingleThreadExecutor()

    internal fun start(context: Context) {
        app = context.applicationContext
        nameChannels()
        nativeInit()
        // Эту же папку Tauri выдаёт как app_data_dir.
        worker.execute { nativeBoot(app.dataDir.path) }
        watchNetwork()
    }

    /** Заводит разделы уведомлений, а у готовых меняет только название. */
    private fun nameChannels() {
        val rings = NotificationChannel(
            RINGS, app.words(R.string.ring_channel), NotificationManager.IMPORTANCE_HIGH,
        )
        rings.setSound(
            RingtoneManager.getDefaultUri(RingtoneManager.TYPE_RINGTONE),
            AudioAttributes.Builder().setUsage(AudioAttributes.USAGE_NOTIFICATION_RINGTONE).build(),
        )
        rings.enableVibration(true)
        rings.vibrationPattern = longArrayOf(0, 700, 700, 700, 700)
        val messages = NotificationChannel(
            MESSAGES, app.words(R.string.messages_channel), NotificationManager.IMPORTANCE_HIGH,
        )
        manager().createNotificationChannels(listOf(rings, messages))
    }

    /** Сменилась сеть — старые соединения мертвы, и ждать, пока они сами это заметят, долго. */
    private fun watchNetwork() {
        val changes = object : ConnectivityManager.NetworkCallback() {
            override fun onAvailable(network: Network) = worker.execute { nativeNetwork() }
        }
        runCatching {
            app.getSystemService(ConnectivityManager::class.java)
                .registerDefaultNetworkCallback(changes)
        }.onFailure { warn("смена сети: $it") }
    }

    private fun manager() = app.getSystemService(NotificationManager::class.java)

    // -------------------------------------------------------------- вызывает Rust

    @JvmStatic
    @Synchronized
    fun show(key: String, title: String, text: String, ring: Boolean) {
        if (ring) ringing = key
        val notification = if (ring) incoming(key, title, text) else message(key, title, text)
        // Если в этот миг система обновляла сведения о приложении, Android 14 молча теряет
        // уведомление, а с ним и звонок. Со второго раза оно проходит.
        repeat(3) {
            manager().notify(key, NOTIFICATION, notification)
            if (manager().activeNotifications.any { it.tag == key }) return
            warn("система не приняла уведомление")
        }
    }

    @JvmStatic
    @Synchronized
    fun hide(key: String) {
        manager().cancel(key, NOTIFICATION)
        if (ringing == key) {
            ringing = null
            RingActivity.ringEnded()
        }
    }

    /** Кто сейчас звонит. */
    @Volatile
    private var ringing: String? = null

    internal fun isRinging(key: String) = ringing == key

    /** Android 14 и новее может не пускать вызов на весь экран. */
    @JvmStatic
    fun ringScreen(ask: Boolean): Boolean {
        val allowed = {
            Build.VERSION.SDK_INT < Build.VERSION_CODES.UPSIDE_DOWN_CAKE ||
                manager().canUseFullScreenIntent()
        }
        if (ask && !allowed()) {
            Prompts.openSettings(app, Settings.ACTION_MANAGE_APP_USE_FULL_SCREEN_INTENT)
        }
        return allowed()
    }

    @JvmStatic
    fun saveFile(name: String, data: ByteArray): Boolean = Prompts.saveFile(app, name, data)

    @JvmStatic
    fun fullScreen(on: Boolean, wide: Boolean) {
        mainThread.post { MainActivity.current?.get()?.fullScreen(on, wide) }
    }

    /** Стрим, который останется в окошке, если приложение свернуть; нули — никакой. */
    @JvmStatic
    fun keepFilm(width: Int, height: Int) {
        // Уже и шире этого система окошки не делает.
        val shape = if (width <= 0 || height <= 0) null else when {
            width * 100L > height * 239L -> Rational(239, 100)
            height * 100L > width * 239L -> Rational(100, 239)
            else -> Rational(width, height)
        }
        mainThread.post { MainActivity.current?.get()?.keepFilm(shape) }
    }

    @JvmStatic
    fun barsOn(top: Int, bottom: Int) {
        mainThread.post { Edges.remember(app, top, bottom) }
    }

    @JvmStatic
    fun overlay(scene: String?) {
        val next = scene?.let(::JSONObject)
        mainThread.post { Overlay.show(app, next) }
    }

    @JvmStatic
    fun overlayFace(key: String, data: ByteArray) {
        val picture = BitmapFactory.decodeByteArray(data, 0, data.size) ?: return
        mainThread.post { Overlay.faces[key] = picture }
    }

    /** Можно ли рисовать поверх других программ; `ask` — открыть страницу, где это разрешают. */
    @JvmStatic
    fun overlayAllowed(ask: Boolean): Boolean {
        if (ask && !Settings.canDrawOverlays(app)) {
            Prompts.openSettings(app, Settings.ACTION_MANAGE_OVERLAY_PERMISSION)
        }
        return Settings.canDrawOverlays(app)
    }

    /** Окна может ещё не быть: тогда запрет подхватит оно само, когда откроется. */
    @JvmStatic
    fun hideScreen(on: Boolean) {
        mainThread.post {
            MainActivity.secret = on
            MainActivity.current?.get()?.hideScreen()
        }
    }

    /** Выбрали другой язык. */
    @JvmStatic
    fun rename() {
        nameChannels()
        LinkService.rename(app)
    }

    @JvmStatic
    fun stayConnected(stay: Boolean) {
        LinkService.keep(app, stay)
        if (!stay || Build.VERSION.SDK_INT < Build.VERSION_CODES.TIRAMISU) return
        // Спрашиваем один раз: отказ — тоже ответ, передумать можно в настройках телефона.
        val memory = app.getSharedPreferences("notifier", Context.MODE_PRIVATE)
        val name = Manifest.permission.POST_NOTIFICATIONS
        if (Prompts.granted(app, name) || memory.getBoolean("asked", false)) return
        if (MainActivity.current?.get() == null) return
        memory.edit().putBoolean("asked", true).apply()
        thread { Prompts.request(app, "notifications") }
    }

    @JvmStatic
    fun backgroundAllowed(): Boolean = app.getSystemService(PowerManager::class.java)
        .isIgnoringBatteryOptimizations(app.packageName)

    @JvmStatic
    fun allowBackground(): Boolean {
        if (!backgroundAllowed()) {
            Prompts.openSettings(app, Settings.ACTION_REQUEST_IGNORE_BATTERY_OPTIMIZATIONS)
        }
        return backgroundAllowed()
    }

    // -------------------------------------------------------------- вызывает приложение

    internal fun visible(visible: Boolean) {
        hearNeighbours(visible)
        worker.execute { nativeVisible(visible) }
    }

    /** Пока экран выключен, слушать всю сеть незачем: это тратит батарею. */
    private var neighbours: WifiManager.MulticastLock? = null

    private fun hearNeighbours(hear: Boolean) {
        runCatching {
            if (hear && neighbours == null) {
                neighbours = app.getSystemService(WifiManager::class.java)
                    ?.createMulticastLock("p2call")?.apply {
                        setReferenceCounted(false)
                        acquire()
                    }
            } else if (!hear) {
                neighbours?.release()
                neighbours = null
            }
        }.onFailure { warn("соседи по сети: $it") }
    }

    /** Открыли приложение нажатием на уведомление или ссылкой друга. */
    internal fun open(intent: Intent?) {
        val link = intent?.data?.takeIf { intent.action == Intent.ACTION_VIEW && it.scheme == "p2call" }
        if (link != null) {
            // Ссылка одноразовая: при повторном запуске она уже ни к чему.
            intent.data = null
            worker.execute { nativeInvite(link.toString()) }
            return
        }
        val key = intent?.getStringExtra(EXTRA_KEY) ?: return
        val accept = intent.getStringExtra(EXTRA_ACCEPT) == secret
        // Повторный запуск с тем же намерением не должен снова прыгать в этот чат.
        intent.removeExtra(EXTRA_KEY)
        worker.execute { nativeChosen(key, if (accept) CHOICE_ACCEPT else CHOICE_OPEN) }
    }

    internal fun decline(intent: Intent, done: () -> Unit) {
        decline(intent.getStringExtra(EXTRA_KEY) ?: return done(), done)
    }

    internal fun decline(key: String, done: () -> Unit) = worker.execute {
        nativeChosen(key, CHOICE_DECLINE)
        done()
    }

    internal fun accept(key: String) = worker.execute { nativeChosen(key, CHOICE_ACCEPT) }

    // -------------------------------------------------------------- вид уведомления

    private fun message(key: String, title: String, text: String): Notification =
        NotificationCompat.Builder(app, MESSAGES)
            .setSmallIcon(R.drawable.ic_message)
            .setColor(app.getColor(R.color.accent))
            .setCategory(NotificationCompat.CATEGORY_MESSAGE)
            .setContentTitle(title)
            .setContentText(text)
            .setStyle(NotificationCompat.BigTextStyle().bigText(text))
            .setVisibility(NotificationCompat.VISIBILITY_PRIVATE)
            .setAutoCancel(true)
            .setContentIntent(openIntent(key))
            .build()

    private fun incoming(key: String, title: String, text: String): Notification {
        val caller = Person.Builder().setName(title).setImportant(true).build()
        val screen = ringIntent(key, title, false)
        val decline = PendingIntent.getBroadcast(
            app, key.hashCode(),
            Intent(app, NotifyReceiver::class.java).putExtra(EXTRA_KEY, key),
            PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
        )
        val style = NotificationCompat.CallStyle
            .forIncomingCall(caller, decline, ringIntent(key, title, true))
        return NotificationCompat.Builder(app, RINGS)
            .setSmallIcon(R.drawable.ic_voice)
            .setColor(app.getColor(R.color.accent))
            .setCategory(NotificationCompat.CATEGORY_CALL)
            .setPriority(NotificationCompat.PRIORITY_MAX)
            .setContentText(text)
            .setStyle(style)
            .setOngoing(true)
            .setContentIntent(screen)
            .setFullScreenIntent(screen, true)
            .build()
            // Мелодия повторяется, пока на звонок не ответят.
            .apply { flags = flags or Notification.FLAG_INSISTENT }
    }

    /** Действие у каждого намерения своё: иначе система сочтёт их одинаковыми. */
    private fun openIntent(key: String): PendingIntent = PendingIntent.getActivity(
        app, key.hashCode(),
        Intent(app, MainActivity::class.java)
            .setAction("app.p2call.OPEN:$key")
            .addFlags(Intent.FLAG_ACTIVITY_SINGLE_TOP)
            .putExtra(EXTRA_KEY, key),
        PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
    )

    private fun ringIntent(key: String, name: String, accept: Boolean): PendingIntent =
        PendingIntent.getActivity(
            app, key.hashCode(), RingActivity.intent(app, key, name, accept),
            PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
        )

    /** Ответ в главном окне: там видны переписка и вопросы о разрешениях. */
    internal fun acceptIntent(context: Context, key: String): Intent =
        Intent(context, MainActivity::class.java)
            .setAction("app.p2call.ACCEPT:$key")
            .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_SINGLE_TOP)
            .putExtra(EXTRA_KEY, key)
            .putExtra(EXTRA_ACCEPT, secret)

    internal fun warn(text: String) = Log.w(TAG, text)

    @JvmStatic
    private external fun nativeInit()

    @JvmStatic
    private external fun nativeBoot(data: String)

    @JvmStatic
    private external fun nativeVisible(visible: Boolean)

    @JvmStatic
    private external fun nativeInvite(link: String)

    @JvmStatic
    private external fun nativeNetwork()

    @JvmStatic
    private external fun nativeChosen(key: String, choice: Int)
}

/** Кнопка «Отклонить». Работает, даже если окно закрыто. */
class NotifyReceiver : BroadcastReceiver() {
    override fun onReceive(context: Context, intent: Intent) {
        val pending = goAsync()
        Notifier.decline(intent) { pending.finish() }
    }
}
