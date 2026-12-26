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
        )
    }
}
