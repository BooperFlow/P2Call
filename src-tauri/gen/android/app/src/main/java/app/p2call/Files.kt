package app.p2call

import android.content.ActivityNotFoundException
import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import android.content.Intent
import android.net.Uri
import android.os.PersistableBundle
import android.provider.DocumentsContract
import android.provider.OpenableColumns

/** Файлы, которыми делятся в переписке. Доступ к каждому даёт сам человек, выбирая его. */
object Files {
    private const val KEEP =
        Intent.FLAG_GRANT_READ_URI_PERMISSION or Intent.FLAG_GRANT_PERSISTABLE_URI_PERMISSION
    private const val READ = Intent.FLAG_GRANT_READ_URI_PERMISSION
    private const val WRITE = Intent.FLAG_GRANT_WRITE_URI_PERMISSION

    private lateinit var app: Context

    internal fun start(context: Context) {
        app = context.applicationContext
        nativeInit()
    }

    /** Ссылки и имена выбранных файлов, вперемежку. */
    @JvmStatic
    fun pick(): Array<String> {
        val page = Intent(Intent.ACTION_OPEN_DOCUMENT)
            .addCategory(Intent.CATEGORY_OPENABLE)
            .setType("*/*")
            .putExtra(Intent.EXTRA_ALLOW_MULTIPLE, true)
            .addFlags(KEEP)
        val answer = Prompts.document(page) ?: return emptyArray()
        val several = answer.clipData
        val places = if (several == null) listOfNotNull(answer.data) else several.places()
        return places.flatMap {
            // Собеседник заберёт файл, когда захочет, поэтому доступ нужен и после перезапуска.
            keep(it, READ)
            listOf(it.toString(), nameOf(it))
        }.toTypedArray()
    }

    private fun ClipData.places() = (0 until itemCount).mapNotNull { getItemAt(it).uri }

    /** Пустая строка — человек передумал. */
    @JvmStatic
    fun create(name: String): String {
        val page = Intent(Intent.ACTION_CREATE_DOCUMENT)
            .addCategory(Intent.CATEGORY_OPENABLE)
            .setType("application/octet-stream")
            .putExtra(Intent.EXTRA_TITLE, name)
            .addFlags(KEEP or WRITE)
        val place = Prompts.document(page)?.data ?: return ""
        keep(place, READ or WRITE)
        return place.toString()
    }

    private fun keep(place: Uri, access: Int) {
        runCatching { app.contentResolver.takePersistableUriPermission(place, access) }
            .onFailure { Notifier.warn("доступ к файлу до перезапуска: $it") }
    }

    /** Номер открытого файла; -1 — его нет. */
    @JvmStatic
    fun open(place: String, write: Boolean): Int = runCatching {
        val mode = if (write) "rw" else "r"
        app.contentResolver.openFileDescriptor(Uri.parse(place), mode)?.detachFd()
    }.onFailure { Notifier.warn("файл не открылся: $it") }.getOrNull() ?: -1

    /** Когда файл меняли; ноль — неизвестно. */
    @JvmStatic
    fun changed(place: String): Long =
        ask(Uri.parse(place), DocumentsContract.Document.COLUMN_LAST_MODIFIED) { getLong(it) } ?: 0

    @JvmStatic
    fun remove(place: String) {
        DocumentsContract.deleteDocument(app.contentResolver, Uri.parse(place))
    }

    @JvmStatic
    fun show(place: String): Boolean {
        val uri = Uri.parse(place)
        val name = nameOf(uri)
        val type = android.webkit.MimeTypeMap.getSingleton()
            .getMimeTypeFromExtension(name.substringAfterLast('.', "").lowercase())
        val view = Intent(Intent.ACTION_VIEW).setDataAndType(uri, type ?: "*/*").addFlags(READ)
        val choose = Intent.createChooser(view, name).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
        return try {
            app.startActivity(choose)
            true
        } catch (_: ActivityNotFoundException) {
            false
        }
    }

    private fun nameOf(place: Uri) =
        ask(place, OpenableColumns.DISPLAY_NAME) { getString(it) } ?: "файл"

    private fun <T> ask(place: Uri, column: String, read: android.database.Cursor.(Int) -> T): T? =
        runCatching {
            app.contentResolver.query(place, arrayOf(column), null, null, null)?.use {
                if (it.moveToFirst() && !it.isNull(0)) it.read(0) else null
            }
        }.getOrNull()

    /** Копирует текст. Код с ключами система не покажет на экране и не предложит клавиатуре. */
    @JvmStatic
    fun copy(text: String, secret: Boolean) {
        val clip = ClipData.newPlainText("P2Call", text)
        // Так же этот ключ называется и до Android 13, где для него ещё нет имени.
        val marks = PersistableBundle()
        marks.putBoolean("android.content.extra.IS_SENSITIVE", secret)
        clip.description.extras = marks
        app.getSystemService(ClipboardManager::class.java).setPrimaryClip(clip)
    }

    @JvmStatic
    private external fun nativeInit()
}
