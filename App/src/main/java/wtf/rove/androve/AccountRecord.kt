package wtf.rove.androve

import org.json.JSONObject

data class AccountRecord(
    val Id: String,
    val Label: String,
    val UserId: Long,
    val UserName: String,
    val HasCookie: Boolean,
    val Proxy: ProxyRecord,
    val LuaMemoryMib: Int,
    val Physics: Boolean,
    val Lightweight: Boolean,
    val ProxyMode: String = "manual",
    val LastPlaceId: Long = 0L,
    val LastJobId: String = "",
    val LastPrivate: String = "",
    val LastSeconds: Int = 3600,
    val AutoRejoin: Boolean = true,
    val Device: DeviceRecord = DeviceRecord(),
)

data class AccountSecret(
    val Record: AccountRecord,
    val Cookie: String,
)

object AccountJson {
    fun ToJson(Record: AccountRecord): JSONObject {
        val Proxy = JSONObject()
        Proxy.put("scheme", Record.Proxy.Scheme)
        Proxy.put("host", Record.Proxy.Host)
        Proxy.put("port", Record.Proxy.Port)
        Proxy.put("user", Record.Proxy.User)
        return JSONObject()
            .put("id", Record.Id)
            .put("label", Record.Label)
            .put("user_id", Record.UserId)
            .put("user_name", Record.UserName)
            .put("has_cookie", Record.HasCookie)
            .put("lua_memory_mib", Record.LuaMemoryMib)
            .put("physics", Record.Physics)
            .put("lightweight", Record.Lightweight)
            .put("proxy_mode", Record.ProxyMode)
            .put("last_place_id", Record.LastPlaceId)
            .put("last_job_id", Record.LastJobId)
            .put("last_private", Record.LastPrivate)
            .put("last_seconds", Record.LastSeconds)
            .put("auto_rejoin", Record.AutoRejoin)
            .put("device_preset", Record.Device.Preset)
            .put("user_agent", Record.Device.UserAgent)
            .put("os_platform", Record.Device.OsPlatform)
            .put("os_name", Record.Device.OsName)
            .put("fingerprint", Record.Device.Fingerprint)
            .put("proxy", Proxy)
    }

    fun FromJson(Object: JSONObject): AccountRecord {
        val ProxyObject = Object.optJSONObject("proxy") ?: JSONObject()
        val Proxy = ProxyRecord(
            Scheme = ProxyObject.optString("scheme", "socks5"),
            Host = ProxyObject.optString("host", ""),
            Port = ProxyObject.optInt("port", 1080),
            User = ProxyObject.optString("user", ""),
            Password = "",
        )
        return AccountRecord(
            Id = Object.getString("id"),
            Label = Object.optString("label", "Account"),
            UserId = Object.optLong("user_id", 0L),
            UserName = Object.optString("user_name", ""),
            HasCookie = Object.optBoolean("has_cookie", false),
            Proxy = Proxy,
            LuaMemoryMib = Object.optInt("lua_memory_mib", 512).coerceIn(8, 512),
            Physics = Object.optBoolean("physics", true),
            Lightweight = Object.optBoolean("lightweight", false),
            ProxyMode = Object.optString("proxy_mode", "manual"),
            LastPlaceId = Object.optLong("last_place_id", 0L),
            LastJobId = Object.optString("last_job_id", ""),
            LastPrivate = Object.optString("last_private", ""),
            LastSeconds = Object.optInt("last_seconds", 3600).coerceIn(1, 2592000),
            AutoRejoin = Object.optBoolean("auto_rejoin", true),
            Device = if (Object.has("device_preset")) {
                DeviceRecord(
                    Preset = Object.optString("device_preset", "phone"),
                    UserAgent = Object.optString("user_agent", ""),
                    OsPlatform = Object.optString("os_platform", ""),
                    OsName = Object.optString("os_name", ""),
                    Fingerprint = Object.optString("fingerprint", ""),
                )
            } else {
                DeviceRecord(Preset = "macos", OsPlatform = "OSX", OsName = "MacOS")
            },
        )
    }
}
