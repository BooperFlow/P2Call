package app.p2call

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.pm.ServiceInfo
import android.os.Build
import android.os.IBinder
import androidx.core.app.NotificationCompat
import androidx.core.app.ServiceCompat
import androidx.core.content.ContextCompat

/**
 * Держит связь с сервером, пока приложение закрыто. Своего сервера, который будил бы телефон,
 * у P2Call нет, поэтому система должна знать, что процесс нужен.
 */
class LinkService : Service() {
    override fun onBind(intent: Intent?): IBinder? = null

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        val type = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.UPSIDE_DOWN_CAKE) {
            ServiceInfo.FOREGROUND_SERVICE_TYPE_SPECIAL_USE
        } else {
            0
        }
        try {
            ServiceCompat.startForeground(this, NOTIFICATION, notification(), type)
        } catch (error: RuntimeException) {
            Notifier.warn("связь в фоне: $error")
            stopSelf()
            return START_NOT_STICKY
        }
        if (!wanted(this)) {
            ServiceCompat.stopForeground(this, ServiceCompat.STOP_FOREGROUND_REMOVE)
            stopSelf()
            return START_NOT_STICKY
        }
        return START_STICKY
    }

    private fun notification(): Notification {
        val channel = NotificationChannel(
            CHANNEL, words(R.string.link_channel), NotificationManager.IMPORTANCE_MIN,
        )
        channel.description = words(R.string.link_channel_about)
        channel.setShowBadge(false)
        getSystemService(NotificationManager::class.java).createNotificationChannel(channel)
        val open = PendingIntent.getActivity(
            this, 0,
            Intent(this, MainActivity::class.java).addFlags(Intent.FLAG_ACTIVITY_SINGLE_TOP),
            PendingIntent.FLAG_IMMUTABLE,
        )
        return NotificationCompat.Builder(this, CHANNEL)
            .setSmallIcon(R.drawable.ic_message)
            .setContentTitle(words(R.string.link_title))
            .setContentText(words(R.string.link_text))
            .setContentIntent(open)
            .setColor(getColor(R.color.accent))
            .setOngoing(true)
            .setShowWhen(false)
            .setPriority(NotificationCompat.PRIORITY_MIN)
            .build()
    }

    internal companion object {
        private const val CHANNEL = "link"
        private const val NOTIFICATION = 2

        private fun memory(context: Context) =
            context.getSharedPreferences("notifier", Context.MODE_PRIVATE)

        private fun wanted(context: Context) = memory(context).getBoolean("stay", false)

        /** Решение запоминается: после перезагрузки телефона спросить ещё не у кого. */
        fun keep(context: Context, stay: Boolean) {
            memory(context).edit().putBoolean("stay", stay).apply()
            if (stay) resume(context) else context.stopService(Intent(context, LinkService::class.java))
        }

        /** Служба, которая уже работает, покажет уведомление заново, на новом языке. */
        fun rename(context: Context) = resume(context)

        fun resume(context: Context) {
            if (!wanted(context)) return
            val intent = Intent(context, LinkService::class.java)
            // Из фона Android может отказать; тогда служба начнётся со следующим открытием.
            runCatching { ContextCompat.startForegroundService(context, intent) }
                .onFailure { Notifier.warn("связь в фоне не запустилась: $it") }
        }
    }
}

/** Телефон включили или P2Call обновился: возвращаемся на связь. */
class WakeReceiver : BroadcastReceiver() {
    override fun onReceive(context: Context, intent: Intent) {
        val expected = setOf(Intent.ACTION_BOOT_COMPLETED, Intent.ACTION_MY_PACKAGE_REPLACED)
        if (intent.action in expected) LinkService.resume(context)
    }
}
