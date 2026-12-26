package wtf.rove.androve

import android.content.Context
import org.json.JSONObject
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.CopyOnWriteArrayList
import java.util.concurrent.atomic.AtomicLong

/**
 * One live Rove worker per account. Opening the same account again does not
 * kill a different account's process, so several accounts can sit in a game
 * at the same time, each on its own cookie and its own proxy.
 */
object SessionRegistry {
    class Live(
        val Generation: Long,
        val Label: String,
        val Process: SessionProcess,
        val Log: StringBuilder,
        var Summary: String,
        val Listeners: CopyOnWriteArrayList<(JSONObject) -> Unit>,
    )

    private val NextGeneration = AtomicLong(1)
    private val Clients = ConcurrentHashMap<String, Live>()

    fun Current(Id: String): Live? = Clients[Id]

    fun ActiveLabels(): String {
        val Names = Clients.values.map { it.Label }.distinct()
        return if (Names.isEmpty()) "AndRove" else Names.joinToString(", ")
    }

    fun Open(Context: Context, Secret: AccountSecret, Options: LaunchOptions): Live {
        val Id = Secret.Record.Id
        val Generation = NextGeneration.getAndIncrement()
        val Previous = Clients.remove(Id)
        Previous?.Process?.Leave()
        val Log = StringBuilder()
        val Listeners = CopyOnWriteArrayList<(JSONObject) -> Unit>()
        val Process = SessionProcess(Context, Secret, Options, { Frame ->
            val Current = Clients[Id]
            if (Current != null && Current.Generation == Generation) {
                synchronized(Current.Log) {
                    val Line = FrameLine(Frame)
                    if (Line.isNotEmpty()) {
                        Current.Log.append(Line)
                        Current.Log.append('\n')
                        if (Current.Log.length > 24000) {
                            Current.Log.delete(0, Current.Log.length - 18000)
                        }
                    }
                    val Summary = SummaryOf(Frame)
                    if (Summary != null) {
                        Current.Summary = Summary
                    }
                }
                for (Listener in Current.Listeners) {
                    Listener(Frame)
                }
            }
        }, { Code ->
            val Current = Clients[Id]
            if (Current != null && Current.Generation == Generation) {
                synchronized(Current.Log) {
                    Current.Log.append("worker exit $Code\n")
                }
                Clients.remove(Id, Current)
                SessionPresence.Down(Context)
                val Gone = JSONObject().put("kind", "notice").put("message", "worker exit $Code")
                for (Listener in Listeners) {
                    Listener(Gone)
                }
            }
        })
        val Opened = Live(Generation, Secret.Record.Label, Process, Log, "starting ${Secret.Record.Label}", Listeners)
        Clients[Id] = Opened
        if (Previous == null) {
            SessionPresence.Up(Context)
        }
        Thread({ Process.Start() }, "AndRoveStart").start()
        return Opened
    }

    fun Leave(Context: Context, Id: String) {
        val Current = Clients.remove(Id) ?: return
        Current.Process.Leave()
        SessionPresence.Down(Context)
    }

    private fun FrameLine(Frame: JSONObject): String {
        val Kind = Frame.optString("kind")
        return when (Kind) {
            "joined" -> "joined place ${Frame.optLong("place_id")} server ${Frame.optString("job_id")} as ${Frame.optString("user_name")}"
            "telemetry" -> ""
            "live_reply" -> {
                if (!Frame.optBoolean("ok")) {
                    "live ${Frame.optString("error")}"
                } else {
                    val Parts = Frame.optJSONObject("data")?.optJSONArray("parts")
                    if (Parts != null) "replicated parts ${Parts.length()}" else ""
                }
            }
            "live_event" -> {
                val Name = Frame.optString("event")
                if (Name == "world" || Name.isEmpty()) "" else "event $Name ${Frame.opt("data")}"
            }
            "runtime" -> "luau ${Frame.opt("reply")}"
            "job" -> "job ${Frame.opt("reply")}"
            "error" -> "error ${Frame.optString("message")}"
            "notice" -> Frame.optString("message")
            "finished" -> "finished ${Frame.optJSONObject("report") ?: Frame}"
            "proxy_check" -> Frame.toString()
            "clipboard" -> "clipboard ${Frame.optString("text")}"
            "save_progress" -> "save ${Frame.opt("progress")}"
            else -> if (Kind.isEmpty()) "" else Frame.toString()
        }
    }

    private fun SummaryOf(Frame: JSONObject): String? {
        return when (Frame.optString("kind")) {
            "telemetry" -> {
                val Data = Frame.optJSONObject("data") ?: return null
                val Proxy = Data.optJSONObject("proxy")
                val Via = if (Proxy != null && Proxy.optBoolean("active")) {
                    " · proxy ${Proxy.optString("scheme")} ${Proxy.optString("host")}:${Proxy.optInt("port")}"
                } else {
                    ""
                }
                "phase ${Data.optString("phase")} · luau_ready ${Data.optBoolean("luau_ready")} · world_nodes ${Data.opt("world_nodes")} · rtt ${Data.opt("rtt_ms")} · rss ${Data.optLong("rss_bytes")}$Via"
            }
            "live_reply" -> {
                val Data = Frame.optJSONObject("data") ?: return null
                val Me = Data.optJSONObject("me") ?: return null
                val Players = Data.optJSONArray("players")
                "you ${Me.optString("name")} at ${Me.opt("pos")} · players ${Players?.length() ?: 0} · health ${Me.opt("health")}"
            }
            "live_event" -> {
                if (Frame.optString("event") != "world") {
                    return null
                }
                val Data = Frame.optJSONObject("data") ?: return null
                val Me = Data.optJSONObject("me") ?: return null
                val Players = Data.optJSONArray("players")
                "you ${Me.optString("name")} at ${Me.opt("pos")} · players ${Players?.length() ?: 0} · health ${Me.opt("health")}"
            }
            else -> null
        }
    }
}

object SessionPresence {
    private val Count = AtomicLong(0)

    fun Up(Context: Context) {
        Count.incrementAndGet()
        ServiceSession.Start(Context, SessionRegistry.ActiveLabels())
    }

    fun Down(Context: Context) {
        val Left = Count.decrementAndGet()
        if (Left <= 0) {
            Count.set(0)
            ServiceSession.Stop(Context)
        } else {
            ServiceSession.Start(Context, SessionRegistry.ActiveLabels())
        }
    }
}
