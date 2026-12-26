package wtf.rove.androve

import android.security.keystore.KeyGenParameterSpec
import android.security.keystore.KeyProperties
import java.security.KeyStore
import javax.crypto.Cipher
import javax.crypto.KeyGenerator
import javax.crypto.SecretKey
import javax.crypto.spec.GCMParameterSpec

/**
 * AES-256-GCM key that never leaves the Android Keystore.
 * Cookie values and proxy passwords are stored only as these blobs.
 */
object KeystoreCipher {
    private const val Alias = "AndRoveVaultKey"
    private const val StoreName = "AndroidKeyStore"
    private const val Transformation = "AES/GCM/NoPadding"
    private const val IvLength = 12
    private const val TagBits = 128

    private fun Key(): SecretKey {
        val Store = KeyStore.getInstance(StoreName)
        Store.load(null)
        val Existing = Store.getKey(Alias, null) as? SecretKey
        if (Existing != null) {
            return Existing
        }
        val Generator = KeyGenerator.getInstance(KeyProperties.KEY_ALGORITHM_AES, StoreName)
        val Spec = KeyGenParameterSpec.Builder(
            Alias,
            KeyProperties.PURPOSE_ENCRYPT or KeyProperties.PURPOSE_DECRYPT,
        )
            .setBlockModes(KeyProperties.BLOCK_MODE_GCM)
            .setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_NONE)
            .setKeySize(256)
            .setRandomizedEncryptionRequired(true)
            .build()
        Generator.init(Spec)
        return Generator.generateKey()
    }

    fun Encrypt(Plain: ByteArray): ByteArray {
        val CipherBox = Cipher.getInstance(Transformation)
        CipherBox.init(Cipher.ENCRYPT_MODE, Key())
        val Iv = CipherBox.iv
        val Body = CipherBox.doFinal(Plain)
        val Out = ByteArray(Iv.size + Body.size)
        System.arraycopy(Iv, 0, Out, 0, Iv.size)
        System.arraycopy(Body, 0, Out, Iv.size, Body.size)
        return Out
    }

    fun Decrypt(Blob: ByteArray): ByteArray {
        if (Blob.size <= IvLength) {
            throw IllegalArgumentException("The vault blob is too short")
        }
        val Iv = Blob.copyOfRange(0, IvLength)
        val Body = Blob.copyOfRange(IvLength, Blob.size)
        val CipherBox = Cipher.getInstance(Transformation)
        CipherBox.init(Cipher.DECRYPT_MODE, Key(), GCMParameterSpec(TagBits, Iv))
        return CipherBox.doFinal(Body)
    }
}
