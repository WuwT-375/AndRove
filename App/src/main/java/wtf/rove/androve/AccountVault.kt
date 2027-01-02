package wtf.rove.androve

import android.content.Context
import android.util.Base64
import org.json.JSONArray
import org.json.JSONObject
import java.io.File
import java.util.UUID

/**
 * Account index is JSON without secrets. The cookie and the proxy password
 * live in a second file, AES-GCM under the Android Keystore key.
 */
object AccountVault {
    private lateinit var Root: File
    private lateinit var IndexFile: File

    fun Open(Context: Context) {
        Root = File(Context.filesDir, "Accounts")
        Root.mkdirs()
        IndexFile = File(Root, "Index.json")
        if (!IndexFile.exists()) {
            IndexFile.writeText("[]")
        }
    }

    fun List(): List<AccountRecord> {
        val Text = IndexFile.readText()
        val Array = JSONArray(Text)
        val Out = ArrayList<AccountRecord>(Array.length())
        for (Index in 0 until Array.length()) {
            Out.add(AccountJson.FromJson(Array.getJSONObject(Index)))
        }
        return Out
    }

    fun Get(Id: String): AccountRecord? = List().firstOrNull { it.Id == Id }

    fun LoadSecret(Id: String): AccountSecret? {
        val Record = Get(Id) ?: return null
        val BlobFile = File(Root, "$Id.secret")
        if (!BlobFile.exists()) {
            return AccountSecret(Record, "")
        }
        val Envelope = JSONObject(BlobFile.readText())
        val Cookie = DecryptField(Envelope.optString("cookie", ""))
        val Password = DecryptField(Envelope.optString("proxy_password", ""))
        val WithPassword = Record.copy(Proxy = Record.Proxy.copy(Password = Password))
        return AccountSecret(WithPassword, Cookie)
    }

    fun Save(Id: String?, Label: String, CookieRaw: String?, Proxy: ProxyRecord, LuaMemoryMib: Int, Physics: Boolean, Lightweight: Boolean, Device: DeviceRecord = DeviceRecord(), ProxyMode: String = "manual") {
        val Existing = Id?.let { LoadSecret(it) }
        val Cookie = when {
            CookieRaw == null -> Existing?.Cookie ?: ""
            CookieRaw.isBlank() -> Existing?.Cookie ?: ""
            else -> CookieRules.Clean(CookieRaw) ?: throw IllegalArgumentException("Cookie must be a .ROBLOSECURITY value, 100 to 4096 characters, no spaces")
        }
        val Password = if (Proxy.Password.isEmpty() && Existing != null && Proxy.Host == Existing.Record.Proxy.Host) {
            Existing.Record.Proxy.Password
        } else {
            Proxy.Password
        }
        val FinalProxy = Proxy.copy(Password = Password)
        val FinalId = Id ?: UUID.randomUUID().toString()
        val Record = AccountRecord(
            Id = FinalId,
            Label = Label.ifBlank { "Account" },
            UserId = Existing?.Record?.UserId ?: 0L,
            UserName = Existing?.Record?.UserName ?: "",
            HasCookie = Cookie.isNotEmpty(),
            Proxy = FinalProxy.copy(Password = ""),
            LuaMemoryMib = LuaMemoryMib.coerceIn(8, 512),
            Physics = Physics,
            Lightweight = Lightweight,
            ProxyMode = when (ProxyMode) {
                "dynamic", "direct", "manual" -> ProxyMode
                else -> "manual"
            },
            LastPlaceId = Existing?.Record?.LastPlaceId ?: 0L,
            LastJobId = Existing?.Record?.LastJobId ?: "",
            LastPrivate = Existing?.Record?.LastPrivate ?: "",
            LastSeconds = Existing?.Record?.LastSeconds ?: 3600,
            AutoRejoin = Existing?.Record?.AutoRejoin ?: true,
            Device = Device,
        )
        val Envelope = JSONObject()
            .put("cookie", EncryptField(Cookie))
            .put("proxy_password", EncryptField(Password))
        File(Root, "$FinalId.secret").writeText(Envelope.toString())
        val Next = List().filter { it.Id != FinalId }.toMutableList()
        Next.add(Record)
        WriteIndex(Next)
    }

    fun RememberIdentity(Id: String, UserId: Long, UserName: String) {
        val Next = List().map { Record ->
            if (Record.Id == Id) Record.copy(UserId = UserId, UserName = UserName) else Record
        }
        WriteIndex(Next)
    }

    fun RememberLaunch(Id: String, PlaceId: Long, JobId: String, PrivateLink: String, Seconds: Int, AutoRejoin: Boolean) {
        val Next = List().map { Record ->
            if (Record.Id != Id) {
                Record
            } else {
                Record.copy(
                    LastPlaceId = PlaceId,
                    LastJobId = JobId,
                    LastPrivate = PrivateLink,
                    LastSeconds = Seconds.coerceIn(1, 2592000),
                    AutoRejoin = AutoRejoin,
                )
            }
        }
        WriteIndex(Next)
    }

    fun Delete(Id: String) {
        File(Root, "$Id.secret").delete()
        WriteIndex(List().filter { it.Id != Id })
    }

    private fun WriteIndex(Records: List<AccountRecord>) {
        val Array = JSONArray()
        for (Record in Records) {
            Array.put(AccountJson.ToJson(Record))
        }
        IndexFile.writeText(Array.toString())
    }

    private fun EncryptField(Plain: String): String {
        if (Plain.isEmpty()) {
            return ""
        }
        val Blob = KeystoreCipher.Encrypt(Plain.toByteArray(Charsets.UTF_8))
        return Base64.encodeToString(Blob, Base64.NO_WRAP)
    }

    private fun DecryptField(Encoded: String): String {
        if (Encoded.isEmpty()) {
            return ""
        }
        val Blob = Base64.decode(Encoded, Base64.NO_WRAP)
        return String(KeystoreCipher.Decrypt(Blob), Charsets.UTF_8)
    }
}
