package wtf.rove.androve

import android.content.Context
import org.json.JSONArray
import org.json.JSONObject
import java.net.HttpURLConnection
import java.net.URL
import java.util.concurrent.ConcurrentHashMap
import kotlin.random.Random

data class VpnEndpoint(val Host: String, val Port: Int, val Scheme: String)

data class VpnProvider(
    val Id: String,
    val Name: String,
    val Scheme: String,
    val Sources: List<JSONObject>,
    var Endpoints: List<VpnEndpoint> = emptyList(),
    var LoadedAt: Long = 0L,
)

/**
 * Spreads dynamic-proxy profiles across free VPN sources from assets/vpn_catalog.json.
 * Prefer many providers with few profiles each over packing to MaxPerVpn.
 */
object VpnPool {
    private val Assign = ConcurrentHashMap<String, String>()
    private var Providers: List<VpnProvider> = emptyList()
    private val Gate = Any()

    fun EnsureLoaded(Context: Context) {
        if (Providers.isNotEmpty()) {
            return
        }
        synchronized(Gate) {
            if (Providers.isNotEmpty()) {
                return
            }
            try {
                val Text = Context.assets.open("vpn_catalog.json").bufferedReader().readText()
                val Root = JSONObject(Text)
                val Array = Root.optJSONArray("providers") ?: JSONArray()
                val List = ArrayList<VpnProvider>()
                for (Index in 0 until Array.length()) {
                    val Item = Array.optJSONObject(Index) ?: continue
                    val Sources = ArrayList<JSONObject>()
                    val Src = Item.optJSONArray("sources") ?: JSONArray()
                    for (S in 0 until Src.length()) {
                        Src.optJSONObject(S)?.let { Sources.add(it) }
                    }
                    List.add(
                        VpnProvider(
                            Id = Item.optString("id"),
                            Name = Item.optString("name"),
                            Scheme = Item.optString("scheme", "socks5"),
                            Sources = Sources,
                        ),
                    )
                }
                Providers = List
            } catch (Ignored: Exception) {
                Providers = emptyList()
            }
        }
    }

    fun Release(ProfileId: String) {
        Assign.remove(ProfileId)
    }

    fun Assign(Context: Context, ProfileId: String, MaxPerVpn: Int): ProxyRecord? {
        EnsureLoaded(Context)
        val Cap = MaxPerVpn.coerceIn(1, 50)
        Assign[ProfileId]?.let { Pid ->
            val Prov = Providers.firstOrNull { It -> It.Id == Pid }
            if (Prov != null) {
                val Ep = PickEndpoint(Prov)
                if (Ep != null) {
                    return ProxyRecord(Ep.Scheme, Ep.Host, Ep.Port, "", "")
                }
            }
        }
        val Ranked = Providers.sortedWith(compareBy({ Count(It.Id) }, { Random.nextInt() }))
        for (Prov in Ranked) {
            if (Count(Prov.Id) >= Cap) {
                continue
            }
            val Ep = PickEndpoint(Prov) ?: continue
            Assign[ProfileId] = Prov.Id
            return ProxyRecord(Ep.Scheme, Ep.Host, Ep.Port, "", "")
        }
        return null
    }

    fun Status(): String {
        if (Providers.isEmpty()) {
            return "(no providers)"
        }
        return Providers.joinToString { Prov -> "${Prov.Name}:${Count(Prov.Id)}" }
    }

    private fun Count(ProviderId: String): Int {
        return Assign.values.count { It -> It == ProviderId }
    }

    private fun PickEndpoint(Prov: VpnProvider): VpnEndpoint? {
        val Now = System.currentTimeMillis()
        if (Prov.Endpoints.isEmpty() || Now - Prov.LoadedAt > 600_000L) {
            Refresh(Prov)
        }
        if (Prov.Endpoints.isEmpty()) {
            return null
        }
        return Prov.Endpoints.random()
    }

    private fun Refresh(Prov: VpnProvider) {
        val Found = ArrayList<VpnEndpoint>()
        for (Source in Prov.Sources) {
            try {
                Found.addAll(Fetch(Source, Prov.Scheme))
            } catch (Ignored: Exception) {
            }
        }
        val Seen = HashSet<String>()
        val Clean = ArrayList<VpnEndpoint>()
        for (Ep in Found) {
            val Key = "${Ep.Host}:${Ep.Port}:${Ep.Scheme}"
            if (Seen.add(Key)) {
                Clean.add(Ep)
            }
            if (Clean.size >= 80) {
                break
            }
        }
        Prov.Endpoints = Clean
        Prov.LoadedAt = System.currentTimeMillis()
    }

    private fun Fetch(Source: JSONObject, DefaultScheme: String): List<VpnEndpoint> {
        val UrlText = Source.optString("url")
        val Kind = Source.optString("type", "text_lines")
        val Conn = (URL(UrlText).openConnection() as HttpURLConnection).apply {
            connectTimeout = 15000
            readTimeout = 20000
            setRequestProperty("User-Agent", "AndRove/1.0")
        }
        val Body = Conn.inputStream.bufferedReader().readText()
        Conn.disconnect()
        val Out = ArrayList<VpnEndpoint>()
        if (Kind == "json_list") {
            val Root: Any = try {
                JSONArray(Body)
            } catch (Ignored: Exception) {
                JSONObject(Body)
            }
            val Array = when (Root) {
                is JSONArray -> Root
                is JSONObject -> Root.optJSONArray("proxies")
                    ?: Root.optJSONArray("data")
                    ?: Root.optJSONArray("list")
                    ?: JSONArray()
                else -> JSONArray()
            }
            val HostKey = Source.optString("host_key", "server")
            val PortKey = Source.optString("port_key", "port")
            for (Index in 0 until Array.length()) {
                val Item = Array.optJSONObject(Index) ?: continue
                if (Item.optBoolean("active", true).not() && Item.has("active")) {
                    continue
                }
                val Host = Item.optString(HostKey).ifEmpty { Item.optString("host") }.ifEmpty { Item.optString("ip") }
                val Port = Item.optInt(PortKey, Item.optInt("port", 0))
                if (Host.isNotBlank() && Port in 1..65535) {
                    Out.add(VpnEndpoint(Host, Port, DefaultScheme))
                }
            }
        } else {
            for (Raw in Body.lineSequence()) {
                var Line = Raw.trim()
                if (Line.isEmpty() || Line.startsWith("#")) {
                    continue
                }
                Line = Line.split(Regex("\\s+")).first()
                var Scheme = DefaultScheme
                if ("://" in Line) {
                    val Parts = Line.split("://", limit = 2)
                    Scheme = Parts[0].replace("socks5h", "socks5")
                    Line = Parts[1].substringAfter("@")
                }
                if (":" !in Line) {
                    continue
                }
                val Host = Line.substringBeforeLast(":").trim('[', ']')
                val Port = Line.substringAfterLast(":").toIntOrNull() ?: continue
                if (Host.isNotBlank() && Port in 1..65535) {
                    Out.add(VpnEndpoint(Host, Port, Scheme))
                }
            }
        }
        return Out
    }
}
