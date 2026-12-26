package app.p2call

import android.content.Context
import android.content.res.Configuration
import java.io.File
import java.util.Locale

/** Язык, который выбрали в настройках приложения: у системы он может быть другим. */
internal fun Context.words(): Context {
    // Файл пишет Rust (words.rs). Пока его нет, верен язык системы.
    val chosen = runCatching { File(applicationContext.dataDir, "language").readText().trim() }
    val language = chosen.getOrNull()?.takeIf { it.isNotEmpty() } ?: return this
    val settings = Configuration(resources.configuration)
    settings.setLocale(Locale.forLanguageTag(language))
    return createConfigurationContext(settings)
}

internal fun Context.words(id: Int, vararg parts: Any?): String = words().getString(id, *parts)
