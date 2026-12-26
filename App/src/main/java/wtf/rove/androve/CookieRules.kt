package wtf.rove.androve

/**
 * Same acceptance rules as desktop Rove `vault.rs` `clean_cookie`:
 * a bare value, `.ROBLOSECURITY=…`, quoted, or a `name=value; …` line.
 * The stored secret is only the cookie value, never the attribute name.
 */
object CookieRules {
    fun Clean(Raw: String): String? {
        var Text = Raw.trim().trim('"').trim('\'').trim()
        val Marker = ".ROBLOSECURITY="
        val Start = Text.indexOf(Marker)
        if (Start >= 0) {
            Text = Text.substring(Start + Marker.length)
            val End = Text.indexOf(';')
            if (End >= 0) {
                Text = Text.substring(0, End)
            }
        }
        Text = Text.trim()
        if (Text.length < 100 || Text.length > 4096) {
            return null
        }
        for (Ch in Text) {
            if (Ch.isWhitespace() || Ch.isISOControl()) {
                return null
            }
        }
        return Text
    }
}
