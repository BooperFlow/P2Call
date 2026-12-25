package app.p2call

import android.Manifest
import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.content.Context
import android.content.Intent
import android.content.pm.ServiceInfo
import android.net.wifi.WifiManager
import android.os.Build
import android.os.IBinder
import android.os.PowerManager
import android.util.Log
import androidx.core.app.NotificationCompat
import androidx.core.app.Person
import androidx.core.app.ServiceCompat
import androidx.core.content.ContextCompat
import androidx.core.graphics.drawable.IconCompat
import java.util.concurrent.CompletableFuture
import java.util.concurrent.TimeUnit
import org.json.JSONObject

/**
 * Держит разговор живым, когда P2Call свёрнут или экран погашен, и показывает уведомление
 * с кнопками. Всё состояние меняется только в главном потоке.
 */
class CallService : Service() {
    private var cpu: PowerManager.WakeLock? = null
    private var wifi: WifiManager.WifiLock? = null

    override fun onBind(intent: Intent?): IBinder? = null

    override fun onCreate() {
        super.onCreate()
        instance = this
        val channel = NotificationChannel(
            CHANNEL, getString(R.string.call_channel), NotificationManager.IMPORTANCE_LOW,
        )
        channel.description = getString(R.string.call_channel_about)
        channel.setShowBadge(false)
        getSystemService(NotificationManager::class.java).createNotificationChannel(channel)

        cpu = getSystemService(PowerManager::class.java)
            .newWakeLock(PowerManager.PARTIAL_WAKE_LOCK, "P2Call:call")
            .apply { acquire() }
        val mode = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
            WifiManager.WIFI_MODE_FULL_LOW_LATENCY
        } else {
            @Suppress("DEPRECATION")
            WifiManager.WIFI_MODE_FULL_HIGH_PERF
        }
        wifi = applicationContext.getSystemService(WifiManager::class.java)
            .createWifiLock(mode, "P2Call:call")
            .apply { acquire() }
    }

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        when (intent?.action) {
            ACTION_MUTE -> CallBridge.control(CallBridge.CONTROL_TOGGLE_MUTE)
            ACTION_LEAVE -> CallBridge.control(CallBridge.CONTROL_LEAVE)
        }
        // Система ждёт уведомления в любом случае, даже если разговор успел кончиться.
        present()
        if (state == null) finish()
        return START_NOT_STICKY
    }

    /** Смахнули приложение из списка недавних — значит, хотели выйти совсем. */
    override fun onTaskRemoved(rootIntent: Intent?) {
        CallBridge.control(CallBridge.CONTROL_LEAVE)
        super.onTaskRemoved(rootIntent)
    }

    override fun onDestroy() {
        instance = null
        cpu?.release()
        wifi?.release()
        super.onDestroy()
    }

    private fun finish() {
        ServiceCompat.stopForeground(this, ServiceCompat.STOP_FOREGROUND_REMOVE)
        stopSelf()
    }

    private fun present(): Boolean = try {
        ServiceCompat.startForeground(this, NOTIFICATION, notification(), types())
        true
    } catch (error: RuntimeException) {
        // Из фона Android может не дать взять микрофон или камеру; разговор при этом идёт.
        Log.w(TAG, "сервис разговора: $error")
        false
    }

    private fun types(): Int {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.Q) return 0
        var types = 0
        if (projecting) types = types or ServiceInfo.FOREGROUND_SERVICE_TYPE_MEDIA_PROJECTION
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
            if (Prompts.granted(this, Manifest.permission.RECORD_AUDIO)) {
                types = types or ServiceInfo.FOREGROUND_SERVICE_TYPE_MICROPHONE
            }
            if (camera && Prompts.granted(this, Manifest.permission.CAMERA)) {
                types = types or ServiceInfo.FOREGROUND_SERVICE_TYPE_CAMERA
            }
        }
        return types
    }

    private fun notification(): Notification {
        val call = state
        val title = call?.optString("title").orEmpty().ifEmpty { getString(R.string.app_name) }
        val muted = call?.optBoolean("muted") == true
        val text = listOfNotNull(
            getString(R.string.calling).takeIf { call?.optBoolean("waiting") == true },
            getString(R.string.sharing_screen).takeIf { projecting },
            getString(R.string.microphone_off).takeIf { muted },
        ).joinToString(" · ")
        val open = PendingIntent.getActivity(
            this, 0,
            Intent(this, MainActivity::class.java).addFlags(Intent.FLAG_ACTIVITY_SINGLE_TOP),
            PendingIntent.FLAG_IMMUTABLE,
        )
        val channel = Person.Builder()
            .setName(title)
            .setIcon(IconCompat.createWithResource(this, R.mipmap.ic_launcher))
            .setImportant(true)
            .build()
        val mute = NotificationCompat.Action.Builder(
            if (muted) R.drawable.ic_mic_off else R.drawable.ic_mic,
            getString(if (muted) R.string.unmute else R.string.mute),
            action(ACTION_MUTE),
        ).build()
        return NotificationCompat.Builder(this, CHANNEL)
            .setSmallIcon(R.drawable.ic_voice)
            .setContentTitle(title)
            .setContentText(text)
            .setContentIntent(open)
            .setCategory(NotificationCompat.CATEGORY_CALL)
            .setOngoing(true)
            .setOnlyAlertOnce(true)
            .setShowWhen(since > 0)
            .setUsesChronometer(since > 0)
            .setWhen(since)
            .setColor(getColor(R.color.accent))
            .setForegroundServiceBehavior(NotificationCompat.FOREGROUND_SERVICE_IMMEDIATE)
            .addAction(mute)
            .setStyle(NotificationCompat.CallStyle.forOngoingCall(channel, action(ACTION_LEAVE)))
            .build()
    }

    private fun action(name: String) = PendingIntent.getService(
        this, 0, Intent(this, CallService::class.java).setAction(name),
        PendingIntent.FLAG_IMMUTABLE,
    )

    internal companion object {
        private const val TAG = "P2Call.Service"
        private const val CHANNEL = "call"
        private const val NOTIFICATION = 1
        private const val ACTION_MUTE = "app.p2call.MUTE"
        private const val ACTION_LEAVE = "app.p2call.LEAVE"

        private var instance: CallService? = null
        private var state: JSONObject? = null
        private var since = 0L
        private var camera = false
        private var projecting = false

        fun update(context: Context, next: JSONObject?) {
            mainThread.post {
                state = next
                since = next?.optLong("since") ?: 0L
                val service = instance
                when {
                    next == null -> {
                        RingActivity.callEnded()
                        camera = false
                        projecting = false
                        service?.finish()
                    }
                    service != null -> service.present()
                    else -> start(context)
                }
                refreshActivity()
            }
        }

        private fun start(context: Context) {
            val intent = Intent(context, CallService::class.java)
            runCatching { ContextCompat.startForegroundService(context, intent) }
                .onFailure { Log.w(TAG, "сервис разговора не запустился: $it") }
        }

        private fun refreshActivity() {
            MainActivity.current?.get()?.onCall(state != null, camera || projecting)
        }

        fun setCamera(active: Boolean) {
            mainThread.post {
                if (camera == active) return@post
                camera = active
                instance?.present()
                refreshActivity()
            }
        }

        /** Объявляет сервис показывающим экран и ждёт, пока система это примет. */
        fun allowProjection(): Boolean {
            val accepted = CompletableFuture<Boolean>()
            mainThread.post {
                projecting = true
                val done = instance?.present() ?: false
                if (!done) projecting = false
                refreshActivity()
                accepted.complete(done)
            }
            return runCatching { accepted.get(5, TimeUnit.SECONDS) }.getOrDefault(false)
        }

        fun projectionEnded() {
            mainThread.post {
                if (!projecting) return@post
                projecting = false
                if (state != null) instance?.present()
                refreshActivity()
            }
        }
    }
}
