package app.p2call

import android.app.PendingIntent
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.pm.PackageInstaller
import android.net.ConnectivityManager
import android.os.Build
import android.util.Log
import java.io.File
import java.io.IOException
import java.net.HttpURLConnection
import java.net.URL

private const val TAG = "P2Call.Update"

/**
 * Обновление из релизов GitHub. Чужой APK поверх себя поставить нельзя: Android принимает
 * только файл с тем же сертификатом подписи.
 */
internal object Updater {
    private const val TEXT_LIMIT = 1024 * 1024

    fun isMetered(context: Context): Boolean =
        context.getSystemService(ConnectivityManager::class.java).isActiveNetworkMetered

    fun fetchText(url: String): String = open(url) { connection ->
        val text = connection.inputStream.readNBytesCompat(TEXT_LIMIT + 1)
        if (text.size > TEXT_LIMIT) throw IOException("ответ слишком велик")
        text.decodeToString()
    }

    fun download(context: Context, url: String): String = open(url) { connection ->
        val folder = File(context.cacheDir, "update").apply { mkdirs() }
        folder.listFiles()?.forEach(File::delete)
        val file = File(folder, "P2Call.apk")
        file.outputStream().use { connection.inputStream.copyTo(it) }
        val expected = connection.contentLengthLong
        if (expected >= 0 && file.length() != expected) throw IOException("загрузка оборвалась")
        file.path
    }

    private fun <T> open(address: String, read: (HttpURLConnection) -> T): T {
        val connection = URL(address).openConnection() as HttpURLConnection
        connection.connectTimeout = 15_000
        connection.readTimeout = 30_000
        try {
            if (connection.responseCode != HttpURLConnection.HTTP_OK) {
                throw IOException("сервер ответил ${connection.responseCode}")
            }
            return read(connection)
        } finally {
            connection.disconnect()
        }
    }

    private fun java.io.InputStream.readNBytesCompat(limit: Int): ByteArray {
        val out = java.io.ByteArrayOutputStream()
        val chunk = ByteArray(16 * 1024)
        while (out.size() < limit) {
            val count = read(chunk, 0, minOf(chunk.size, limit - out.size()))
            if (count < 0) break
            out.write(chunk, 0, count)
        }
        return out.toByteArray()
    }

    fun install(context: Context, path: String) {
        if (!Prompts.request(context, "install")) {
            throw IOException("Разрешите P2Call устанавливать приложения")
        }
        val installer = context.packageManager.packageInstaller
        val params =
            PackageInstaller.SessionParams(PackageInstaller.SessionParams.MODE_FULL_INSTALL)
        params.setAppPackageName(context.packageName)
        val file = File(path)
        installer.openSession(installer.createSession(params)).use { session ->
            session.openWrite("P2Call.apk", 0, file.length()).use { out ->
                file.inputStream().use { it.copyTo(out) }
                session.fsync(out)
            }
            // Система дописывает в ответ своё окно согласия, поэтому намерение изменяемое.
            val flags = PendingIntent.FLAG_UPDATE_CURRENT or
                if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) PendingIntent.FLAG_MUTABLE else 0
            val answer = PendingIntent.getBroadcast(
                context, 0, Intent(context, UpdateReceiver::class.java), flags,
            )
            session.commit(answer.intentSender)
        }
    }
}

class UpdateReceiver : BroadcastReceiver() {
    override fun onReceive(context: Context, intent: Intent) {
        val status = intent.getIntExtra(PackageInstaller.EXTRA_STATUS, -1)
        if (status == PackageInstaller.STATUS_PENDING_USER_ACTION) {
            @Suppress("DEPRECATION")
            val ask = intent.getParcelableExtra<Intent>(Intent.EXTRA_INTENT) ?: return
            context.startActivity(ask.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK))
        } else if (status != PackageInstaller.STATUS_SUCCESS) {
            val reason = intent.getStringExtra(PackageInstaller.EXTRA_STATUS_MESSAGE)
            Log.w(TAG, "обновление не встало: $reason")
        }
    }
}
