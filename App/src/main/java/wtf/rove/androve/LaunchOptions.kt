package wtf.rove.androve

/**
 * Arguments the desktop worker accepts (`terminal/src/main.rs` / `backend.rs`).
 * Empty strings and nulls are omitted from the process command line.
 */
data class LaunchOptions(
    val PlaceId: Long,
    val JobId: String,
    val PrivateLink: String,
    val Sandbox: Boolean,
    val Seconds: Int,
    val LuaMemoryMib: Int,
    val Physics: Boolean,
    val Lightweight: Boolean,
    val Afk: Boolean,
    val AfkFps: Int?,
    val JoinOnly: Boolean,
    val SaveGameDir: String,
    val PurchasesJson: String,
    val ProxyCheckOnly: Boolean,
    val AutoRejoin: Boolean = true,
)
