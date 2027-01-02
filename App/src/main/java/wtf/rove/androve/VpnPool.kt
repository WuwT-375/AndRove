package wtf.rove.androve

import android.content.Context
import org.json.JSONArray
import org.json.JSONObject
import java.io.OutputStreamWriter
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

object VpnPool {
    private val Assign = ConcurrentHashMap<String, String>()
    private var Providers: List<VpnProvider> = emptyList()
    private val Gate = Any()

    fun EnsureLoaded(Context: Context) {
        if (Providers.isNotEmpty()) return
        synchronized(Gate) {
            if (Providers.isNotEmpty()) return
            try {
                val Text = Context.assets.open("vpn_catalog.json").bufferedReader().readText()
                val Root = JSONObject(Text)
                val Array = Root.optJSONArray("providers") ?: JSONArray()
                val List = ArrayList<VpnProvider>()
                for (Index in 0 until Array.length()) {
                    val Item = Array.optJSONObject(Index) ?: continue
                    val Sources = ArrayList<JSONObject>()
                    val Src = Item.optJSONArray("sources") ?: JSONArray()
                    for (S in 0 until Src.length()) Src.optJSONObject(S)?.let { Sources.add(it) }
                    List.add(VpnProvider(Item.optString("id"), Item.optString("name"), Item.optString("scheme", "socks5"), Sources))
                }
                Providers = List
            } catch (Ignored: Exception) {
                Providers = emptyList()
            }
        }
    }

    fun Release(ProfileId: String) { Assign.remove(ProfileId) }

    fun Assign(Context: Context, ProfileId: String, MaxPerVpn: Int): ProxyRecord? {
        EnsureLoaded(Context)
        val Cap = MaxPerVpn.coerceIn(1, 50)
        Assign[ProfileId]?.let { Pid ->
            Providers.firstOrNull { it.Id == Pid }?.let { Prov ->
                PickEndpoint(Prov)?.let { return ProxyRecord(it.Scheme, it.Host, it.Port, "", "") }
            }
        }
        val Ranked = Providers.sortedWith(compareBy({ Count(it.Id) }, { Random.nextInt() }))
        for (Prov in Ranked) {
            if (Count(Prov.Id) >= Cap) continue
            val Ep = PickEndpoint(Prov) ?: continue
            Assign[ProfileId] = Prov.Id
            return ProxyRecord(Ep.Scheme, Ep.Host, Ep.Port, "", "")
        }
        for (Prov in Ranked) {
            if (Count(Prov.Id) >= Cap) continue
            Refresh(Prov)
            if (Prov.Endpoints.isNotEmpty()) {
                Assign[ProfileId] = Prov.Id
                val Ep = Prov.Endpoints.random()
                return ProxyRecord(Ep.Scheme, Ep.Host, Ep.Port, "", "")
            }
        }
        return null
    }

    fun Status(): String {
        if (Providers.isEmpty()) return "(no providers)"
        return Providers.joinToString { "${it.Name}:${Count(it.Id)}/${it.Endpoints.size}" }
    }

    fun ProviderCount(): Int = Providers.size

    private fun Count(Id: String) = Assign.values.count { it == Id }

    private fun PickEndpoint(Prov: VpnProvider): VpnEndpoint? {
        if (Prov.Endpoints.isEmpty() || System.currentTimeMillis() - Prov.LoadedAt > 600_000L) Refresh(Prov)
        return Prov.Endpoints.randomOrNull()
    }

    private fun Refresh(Prov: VpnProvider) {
        val Found = ArrayList<VpnEndpoint>()
        for (Source in Prov.Sources) {
            try { Found.addAll(Fetch(Source, Prov.Scheme)) } catch (_: Exception) {}
        }
        val Seen = HashSet<String>()
        val Clean = ArrayList<VpnEndpoint>()
        for (Ep in Found) {
            val Key = "${Ep.Host}:${Ep.Port}:${Ep.Scheme}"
            if (Seen.add(Key)) Clean.add(Ep)
            if (Clean.size >= 120) break
        }
        Prov.Endpoints = Clean
        Prov.LoadedAt = System.currentTimeMillis()
    }

    private fun HttpGet(UrlText: String, Extra: Map<String, String> = emptyMap()): String {
        val Conn = (URL(UrlText).openConnection() as HttpURLConnection).apply {
            connectTimeout = 15000; readTimeout = 20000
            setRequestProperty("User-Agent", "Mozilla/5.0 AndRove/1.0")
            Extra.forEach { (k, v) -> setRequestProperty(k, v) }
        }
        return try { Conn.inputStream.bufferedReader().readText() } finally { Conn.disconnect() }
    }

    private fun HttpPost(UrlText: String, Body: String): String {
        val Conn = (URL(UrlText).openConnection() as HttpURLConnection).apply {
            connectTimeout = 15000; readTimeout = 20000; requestMethod = "POST"; doOutput = true
            setRequestProperty("User-Agent", "Mozilla/5.0 AndRove/1.0")
            setRequestProperty("Content-Type", "application/x-www-form-urlencoded")
        }
        return try {
            OutputStreamWriter(Conn.outputStream).use { it.write(Body) }
            Conn.inputStream.bufferedReader().readText()
        } finally { Conn.disconnect() }
    }

    private fun Fetch(Source: JSONObject, DefaultScheme: String): List<VpnEndpoint> {
        val Kind = Source.optString("type", "text_lines")
        if (Kind == "static") {
            val Out = ArrayList<VpnEndpoint>()
            val Arr = Source.optJSONArray("entries") ?: JSONArray()
            for (I in 0 until Arr.length()) {
                val Item = Arr.optJSONObject(I) ?: continue
                val Host = Item.optString("host"); val Port = Item.optInt("port")
                val Scheme = Item.optString("scheme", DefaultScheme)
                if (Host.isNotBlank() && Port in 1..65535) Out.add(VpnEndpoint(Host, Port, Scheme))
            }
            return Out
        }
        val UrlText = Source.optString("url")
        return when (Kind) {
            "browsec_servers" -> ParseBrowsec(HttpGet(UrlText), DefaultScheme)
            "json_list" -> ParseJsonList(HttpGet(UrlText), Source, DefaultScheme)
            "json_paths" -> ParseJsonPaths(HttpGet(UrlText), Source.optJSONArray("paths"), DefaultScheme)
            "hideme_config" -> ParseHideme(HttpGet(UrlText), DefaultScheme)
            "stealthy_getproxy" -> ParseStealthy(HttpPost(UrlText, "type=0&secret=NotSoSecret&list=1"), DefaultScheme)
            "proxyma_list" -> ParseProxyma(HttpGet(UrlText, mapOf("Origin" to "https://proxyma.space", "Referer" to "https://proxyma.space/")), DefaultScheme)
            "hmip_locations" -> ParseJsonPaths(HttpGet(UrlText), null, DefaultScheme).ifEmpty { ParseTextLines(HttpGet(UrlText), DefaultScheme) }
            "veepn_index" -> ParseVeepn(HttpGet(UrlText))
            "pango_plain" -> ParseTextLines(HttpGet(UrlText), DefaultScheme)
            "pac" -> ParsePac(HttpGet(UrlText))
            else -> ParseTextLines(HttpGet(UrlText), DefaultScheme)
        }
    }

    private fun ParseBrowsec(Body: String, Scheme: String): List<VpnEndpoint> {
        val Out = ArrayList<VpnEndpoint>()
        val Countries = JSONObject(Body).optJSONObject("countries") ?: return Out
        val Keys = Countries.keys()
        while (Keys.hasNext()) {
            val Info = Countries.optJSONObject(Keys.next()) ?: continue
            for (Key in listOf("servers", "free_servers")) {
                val Arr = Info.optJSONArray(Key) ?: continue
                for (I in 0 until Arr.length()) {
                    val Item = Arr.optJSONObject(I) ?: continue
                    val Host = Item.optString("host"); val Port = Item.optInt("port")
                    if (Host.isNotBlank() && Port in 1..65535) Out.add(VpnEndpoint(Host, Port, Scheme))
                }
            }
        }
        return Out
    }

    private fun ParseJsonList(Body: String, Source: JSONObject, Scheme: String): List<VpnEndpoint> {
        val Out = ArrayList<VpnEndpoint>()
        val HostKey = Source.optString("host_key", "server")
        val PortKey = Source.optString("port_key", "port")
        val Root: Any = try { JSONArray(Body) } catch (_: Exception) { JSONObject(Body) }
        val Array = when (Root) {
            is JSONArray -> Root
            is JSONObject -> Root.optJSONArray("proxies") ?: Root.optJSONArray("data") ?: Root.optJSONArray("list") ?: JSONArray()
            else -> JSONArray()
        }
        for (I in 0 until Array.length()) {
            val Item = Array.optJSONObject(I) ?: continue
            if (Item.has("active") && !Item.optBoolean("active", true)) continue
            val Host = Item.optString(HostKey).ifEmpty { Item.optString("host") }.ifEmpty { Item.optString("ip") }
            val Port = Item.optInt(PortKey, Item.optInt("port", 0))
            if (Host.isNotBlank() && Port in 1..65535) Out.add(VpnEndpoint(Host, Port, Scheme))
        }
        return Out
    }

    private fun ParseJsonPaths(Body: String, Paths: JSONArray?, Scheme: String): List<VpnEndpoint> {
        val Out = ArrayList<VpnEndpoint>()
        fun Walk(Node: Any?) {
            when (Node) {
                is JSONArray -> for (I in 0 until Node.length()) Walk(Node.opt(I))
                is JSONObject -> {
                    val Host = Node.optString("host").ifEmpty { Node.optString("server") }.ifEmpty { Node.optString("ip") }.ifEmpty { Node.optString("hostname") }
                    val Port = Node.optInt("port", 0)
                    if (Host.isNotBlank() && Port in 1..65535) Out.add(VpnEndpoint(Host, Port, Scheme))
                    val Keys = Node.keys()
                    while (Keys.hasNext()) {
                        val V = Node.opt(Keys.next())
                        if (V is JSONObject || V is JSONArray) Walk(V)
                    }
                }
            }
        }
        try {
            val Root: Any = if (Body.trim().startsWith("[")) JSONArray(Body) else JSONObject(Body)
            if (Paths != null && Paths.length() > 0) {
                for (I in 0 until Paths.length()) {
                    var Node: Any? = Root
                    for (Part in Paths.optString(I).split(".")) {
                        Node = (Node as? JSONObject)?.opt(Part)
                    }
                    Walk(Node)
                }
            } else Walk(Root)
        } catch (_: Exception) {}
        return Out
    }

    private fun ParseHideme(Body: String, Scheme: String): List<VpnEndpoint> {
        val Out = ArrayList<VpnEndpoint>()
        val Arr = JSONArray(Body)
        for (I in 0 until Arr.length()) {
            val Item = Arr.optJSONObject(I) ?: continue
            val Host = Item.optString("host"); val Port = Item.optInt("port")
            if (Host.isNotBlank() && Port in 1..65535) Out.add(VpnEndpoint(Host, Port, if (Port == 18080) "http" else Scheme))
        }
        return Out
    }

    private fun ParseStealthy(Body: String, Scheme: String): List<VpnEndpoint> {
        val Out = ArrayList<VpnEndpoint>()
        val Root: Any = try { JSONArray(Body) } catch (_: Exception) { JSONObject(Body) }
        val Array = when (Root) {
            is JSONArray -> Root
            is JSONObject -> Root.optJSONArray("proxies") ?: Root.optJSONArray("data") ?: JSONArray()
            else -> JSONArray()
        }
        for (I in 0 until Array.length()) {
            val Item = Array.optJSONObject(I) ?: continue
            val Host = Item.optString("host").trim()
            val Port = when (val Raw = Item.opt("port")) {
                is Number -> Raw.toInt()
                is String -> Raw.toIntOrNull() ?: 0
                else -> 0
            }
            if (Host.isNotBlank() && Port in 1..65535) Out.add(VpnEndpoint(Host, Port, Scheme))
        }
        return Out
    }

    private fun ParseProxyma(Body: String, Scheme: String): List<VpnEndpoint> {
        val Out = ArrayList<VpnEndpoint>()
        val Root: Any = try { JSONArray(Body) } catch (_: Exception) { JSONObject(Body) }
        val Array = when (Root) {
            is JSONArray -> Root
            is JSONObject -> Root.optJSONArray("proxies") ?: Root.optJSONArray("data") ?: Root.optJSONArray("countries") ?: JSONArray()
            else -> JSONArray()
        }
        for (I in 0 until Array.length()) {
            val Item = Array.optJSONObject(I) ?: continue
            if (Item.optString("status") in listOf("offline", "stopped")) continue
            val Host = Item.optString("host").ifEmpty { "proxyma.space" }
            val Port = Item.optInt("port")
            if (Host.isNotBlank() && Port in 1..65535) Out.add(VpnEndpoint(Host, Port, Scheme))
        }
        return Out
    }

    private fun ParseVeepn(Body: String): List<VpnEndpoint> {
        val Out = ArrayList<VpnEndpoint>()
        val Root = JSONObject(Body)
        val Domains = ArrayList<String>()
        Root.optString("free").takeIf { it.isNotBlank() }?.let { Domains.add(it) }
        val Free = Root.optJSONObject("domains")?.optJSONArray("free")
        if (Free != null) for (I in 0 until Free.length()) Domains.add(Free.optString(I))
        for (Domain in Domains) {
            val Host = Domain.removePrefix("https://").removePrefix("http://").substringBefore("/")
            if (Host.isNotBlank()) {
                Out.add(VpnEndpoint(Host, 443, "http"))
                Out.add(VpnEndpoint(Host, 80, "http"))
            }
        }
        return Out
    }

    private fun ParsePac(Body: String): List<VpnEndpoint> {
        val Out = ArrayList<VpnEndpoint>()
        Regex("""PROXY\s+([a-zA-Z0-9.-]+):(\d+)""", RegexOption.IGNORE_CASE).findAll(Body).forEach {
            Out.add(VpnEndpoint(it.groupValues[1], it.groupValues[2].toInt(), "http"))
        }
        Regex("""SOCKS5?\s+([a-zA-Z0-9.-]+):(\d+)""", RegexOption.IGNORE_CASE).findAll(Body).forEach {
            Out.add(VpnEndpoint(it.groupValues[1], it.groupValues[2].toInt(), "socks5"))
        }
        return Out
    }

    private fun ParseTextLines(Body: String, Scheme: String): List<VpnEndpoint> {
        val Out = ArrayList<VpnEndpoint>()
        for (Raw in Body.lineSequence()) {
            var Line = Raw.trim()
            if (Line.isEmpty() || Line.startsWith("#")) continue
            Line = Line.split(Regex("\\s+")).first()
            var Sch = Scheme
            if ("://" in Line) {
                val Parts = Line.split("://", limit = 2)
                Sch = Parts[0].replace("socks5h", "socks5")
                Line = Parts[1].substringAfter("@")
            }
            if (":" !in Line) continue
            val Host = Line.substringBeforeLast(":").trim('[', ']')
            val Port = Line.substringAfterLast(":").toIntOrNull() ?: continue
            if (Host.isNotBlank() && Port in 1..65535) Out.add(VpnEndpoint(Host, Port, Sch))
        }
        return Out
    }
}
