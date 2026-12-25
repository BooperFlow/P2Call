package app.p2call

import android.security.keystore.KeyGenParameterSpec
import android.security.keystore.KeyProperties
import android.util.Base64
import java.security.KeyStore
import javax.crypto.Cipher
import javax.crypto.KeyGenerator
import javax.crypto.SecretKey
import javax.crypto.spec.GCMParameterSpec

/**
 * Запечатывает ключ хранилища ключом из Android Keystore. Тот не покидает защищённую память
 * телефона, поэтому скопированные файлы приложения без самого телефона бесполезны.
 */
internal object Vault {
    private const val STORE = "AndroidKeyStore"
    private const val ALIAS = "p2call.storage"
    private const val CIPHER = "AES/GCM/NoPadding"
    private const val IV = 12

    private fun existing(): SecretKey? =
        KeyStore.getInstance(STORE).apply { load(null) }.getKey(ALIAS, null) as SecretKey?

    private fun create(): SecretKey {
        val purposes = KeyProperties.PURPOSE_ENCRYPT or KeyProperties.PURPOSE_DECRYPT
        val spec = KeyGenParameterSpec.Builder(ALIAS, purposes)
            .setBlockModes(KeyProperties.BLOCK_MODE_GCM)
            .setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_NONE)
            .setKeySize(256)
            .build()
        return KeyGenerator.getInstance(KeyProperties.KEY_ALGORITHM_AES, STORE)
            .apply { init(spec) }.generateKey()
    }

    fun seal(text: String): String {
        val cipher = Cipher.getInstance(CIPHER)
        cipher.init(Cipher.ENCRYPT_MODE, existing() ?: create())
        val sealed = cipher.iv + cipher.doFinal(text.toByteArray())
        return Base64.encodeToString(sealed, Base64.NO_WRAP)
    }

    fun unseal(token: String): String {
        val key = checkNotNull(existing()) { "ключ хранилища пропал из Android Keystore" }
        val sealed = Base64.decode(token, Base64.NO_WRAP)
        val cipher = Cipher.getInstance(CIPHER)
        cipher.init(Cipher.DECRYPT_MODE, key, GCMParameterSpec(128, sealed, 0, IV))
        return String(cipher.doFinal(sealed, IV, sealed.size - IV))
    }
}
