package hk.v8.v9

import android.content.Context
import android.security.keystore.KeyGenParameterSpec
import android.security.keystore.KeyProperties
import android.util.Base64
import java.security.KeyStore
import javax.crypto.Cipher
import javax.crypto.KeyGenerator
import javax.crypto.SecretKey
import javax.crypto.spec.GCMParameterSpec

/**
 * Keeps the sign-in (the platform's token for this phone and who is signed in) across a force stop. It is encrypted with
 * an AES key that lives in the Android Keystore and never leaves it; the encrypted text sits in the app's private
 * preferences, which the manifest keeps out of backups. Signing out, or the platform refusing the token, deletes it.
 */
object SessionStore {
    private const val ALIAS = "v9-session"
    private const val FILE = "session"

    private fun key(): SecretKey {
        val store = KeyStore.getInstance("AndroidKeyStore").apply { load(null) }
        (store.getKey(ALIAS, null) as? SecretKey)?.let { return it }
        val generator = KeyGenerator.getInstance(KeyProperties.KEY_ALGORITHM_AES, "AndroidKeyStore")
        generator.init(
            KeyGenParameterSpec.Builder(ALIAS, KeyProperties.PURPOSE_ENCRYPT or KeyProperties.PURPOSE_DECRYPT)
                .setBlockModes(KeyProperties.BLOCK_MODE_GCM)
                .setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_NONE)
                .setKeySize(256)
                .build()
        )
        return generator.generateKey()
    }

    fun save(context: Context, text: String) {
        runCatching {
            val cipher = Cipher.getInstance("AES/GCM/NoPadding").apply { init(Cipher.ENCRYPT_MODE, key()) }
            val sealed = cipher.doFinal(text.toByteArray())
            val packed = Base64.encodeToString(cipher.iv, Base64.NO_WRAP) + ":" + Base64.encodeToString(sealed, Base64.NO_WRAP)
            context.getSharedPreferences(FILE, Context.MODE_PRIVATE).edit().putString("v", packed).apply()
        }
    }

    /** The kept sign-in, or "" when there is none or it cannot be read (a restored phone, a changed lock screen). */
    fun load(context: Context): String = runCatching {
        val packed = context.getSharedPreferences(FILE, Context.MODE_PRIVATE).getString("v", "") ?: ""
        if (packed.isEmpty()) return ""
        val (iv, sealed) = packed.split(":").let { Base64.decode(it[0], Base64.NO_WRAP) to Base64.decode(it[1], Base64.NO_WRAP) }
        val cipher = Cipher.getInstance("AES/GCM/NoPadding").apply { init(Cipher.DECRYPT_MODE, key(), GCMParameterSpec(128, iv)) }
        String(cipher.doFinal(sealed))
    }.getOrElse { clear(context); "" }

    fun clear(context: Context) {
        context.getSharedPreferences(FILE, Context.MODE_PRIVATE).edit().clear().apply()
    }
}
