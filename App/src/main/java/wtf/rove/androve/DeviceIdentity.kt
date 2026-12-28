package wtf.rove.androve

import android.content.Context
import android.os.Build
import android.provider.Settings
import java.security.MessageDigest

data class DeviceRecord(
    val Preset: String = "phone",
    val UserAgent: String = "",
    val OsPlatform: String = "",
    val OsName: String = "",
    val Fingerprint: String = "",
)

/** What this phone is, and the env the worker copies into Roblox's existing identity fields. */
object DeviceIdentity {
    fun Phone(Context: Context): DeviceRecord {
        val Name = "Android ${Build.VERSION.RELEASE} ${Build.MANUFACTURER} ${Build.MODEL}"
        return DeviceRecord(
            Preset = "phone",
            UserAgent = "",
            OsPlatform = "Android",
            OsName = Name.trim().take(64),
            Fingerprint = Digest(AndroidId(Context)),
        )
    }

    fun Apply(Env: MutableMap<String, String>, Device: DeviceRecord) {
        val Preset = Device.Preset.ifBlank { "phone" }
        if (Device.UserAgent.isNotBlank()) {
            Env["ROVE_USER_AGENT"] = Ascii(Device.UserAgent, 240)
        } else if (Preset != "custom") {
            Env["ROVE_UA_PREFIX"] = when (Preset) {
                "windows" -> "Roblox/WinInet"
                "macos" -> "Roblox/Darwin"
                else -> "Roblox/Android"
            }
            Env["ROVE_VERSION_CHANNEL"] = when (Preset) {
                "windows" -> "WindowsPlayer"
                "macos" -> "MacPlayer"
                else -> "Android"
            }
        }
        if (Device.OsPlatform.isNotBlank()) {
            Env["ROVE_OS_PLATFORM"] = Ascii(Device.OsPlatform, 32)
        }
        if (Device.OsName.isNotBlank()) {
            Env["ROVE_OS_NAME"] = Ascii(Device.OsName, 64)
        }
        val Finger = Device.Fingerprint.trim()
        if (Finger.isNotEmpty()) {
            val Safe = if (Finger.length == 64 && Finger.all { Char -> Char.isDigit() || Char.uppercaseChar() in 'A'..'F' }) {
                Finger.uppercase()
            } else {
                Digest(Finger)
            }
            Env["ROVE_FINGERPRINT"] = Safe
            Env["ROVE_USER_IDENTIFIER"] = Digest("user:$Finger")
        }
    }

    private fun AndroidId(Context: Context): String {
        val Id = Settings.Secure.getString(Context.contentResolver, Settings.Secure.ANDROID_ID).orEmpty()
        return if (Id.isBlank()) Build.FINGERPRINT else Id
    }

    private fun Digest(Text: String): String {
        val Bytes = MessageDigest.getInstance("SHA-256").digest(Text.toByteArray(Charsets.UTF_8))
        return Bytes.joinToString("") { Byte -> "%02X".format(Byte) }
    }

    private fun Ascii(Text: String, Limit: Int): String {
        val Clean = Text.trim().filter { Char -> Char.code in 32..126 }
        return Clean.take(Limit)
    }
}
