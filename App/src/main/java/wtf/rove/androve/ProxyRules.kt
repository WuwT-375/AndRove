package wtf.rove.androve

/**
 * One proxy per account. The file written for the Rove worker is the format
 * `egress/spec.rs` reads: the proxy URL on the first non-comment line.
 * SOCKS5 (with UDP ASSOCIATE) is what a live join needs. HTTP is passed
 * through unchanged; the worker itself refuses it for the game UDP path.
 */
data class ProxyRecord(
    val Scheme: String,
    val Host: String,
    val Port: Int,
    val User: String,
    val Password: String,
) {
    fun IsEmpty(): Boolean = Host.isBlank()

    fun Url(): String {
        val SchemeName = if (Scheme.equals("http", ignoreCase = true)) "http" else "socks5"
        val Auth = if (User.isNotEmpty()) {
            val UserPart = java.net.URLEncoder.encode(User, Charsets.UTF_8.name())
            val PassPart = java.net.URLEncoder.encode(Password, Charsets.UTF_8.name())
            "$UserPart:$PassPart@"
        } else {
            ""
        }
        return "$SchemeName://$Auth$Host:$Port"
    }

    fun FileText(): String {
        return "# AndRove account proxy. The worker sends every connection through this URL.\n" + Url() + "\n"
    }
}

object ProxyRules {
    fun Parse(Url: String): ProxyRecord? {
        val Trimmed = Url.trim()
        if (Trimmed.isEmpty()) {
            return ProxyRecord("socks5", "", 1080, "", "")
        }
        val Lower = Trimmed.lowercase()
        val Scheme = when {
            Lower.startsWith("socks5://") || Lower.startsWith("socks5h://") || Lower.startsWith("socks://") -> "socks5"
            Lower.startsWith("http://") -> "http"
            else -> return null
        }
        val Rest = Trimmed.substringAfter("://")
        if (Rest.isEmpty() || Rest.contains(' ')) {
            return null
        }
        val HostPort: String
        val User: String
        val Password: String
        val At = Rest.lastIndexOf('@')
        if (At >= 0) {
            val Auth = Rest.substring(0, At)
            HostPort = Rest.substring(At + 1)
            val Colon = Auth.indexOf(':')
            if (Colon < 0) {
                User = java.net.URLDecoder.decode(Auth, Charsets.UTF_8.name())
                Password = ""
            } else {
                User = java.net.URLDecoder.decode(Auth.substring(0, Colon), Charsets.UTF_8.name())
                Password = java.net.URLDecoder.decode(Auth.substring(Colon + 1), Charsets.UTF_8.name())
            }
        } else {
            HostPort = Rest
            User = ""
            Password = ""
        }
        val Colon = HostPort.lastIndexOf(':')
        if (Colon <= 0 || Colon == HostPort.length - 1) {
            return null
        }
        val Host = HostPort.substring(0, Colon)
        val Port = HostPort.substring(Colon + 1).toIntOrNull() ?: return null
        if (Host.isBlank() || Port !in 1..65535) {
            return null
        }
        return ProxyRecord(Scheme, Host, Port, User, Password)
    }
}
