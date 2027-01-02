package wtf.rove.androve

import android.content.Context
import org.json.JSONObject
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.CopyOnWriteArrayList
import java.util.concurrent.atomic.AtomicLong

/**
 * One live Rove worker per account. Several accounts stay joined at once,
 * each on its own cookie and proxy. When the worker reports luau_ready this
 * object pulls a world snapshot, a map and a subscription, then runs queued
 * and autoexec scripts. The subscription is renewed until the process ends,
 * including while no activity is open.
 */
object SessionRegistry {
    class Live(
        val Generation: Long,
        val Secret: AccountSecret,
        val Options: LaunchOptions,
        val Process: SessionProcess,
        val Log: StringBuilder,
        var Summary: String,
        val Listeners: CopyOnWriteArrayList<(JSONObject) -> Unit>,
        val Pending: ArrayList<String>,
        val AppContext: Context,
        var UserLeft: Boolean,
        var StopRejoin: Boolean,
        var FinishedOk: Boolean,
        var Ready: Boolean,
        var AutoexecSent: Boolean,
        var WasReady: Boolean,
        var LastTelemetry: String,
        val Rejoins: Int,
    ) {
        val Label: String get() = Secret.Record.Label
    }

    private val NextGeneration = AtomicLong(1)
    private val Clients = ConcurrentHashMap<String, Live>()
    private val Watchers = ConcurrentHashMap<String, CopyOnWriteArrayList<(JSONObject) -> Unit>>()

    fun Current(Id: String): Live? = Clients[Id]

    fun Running(): List<Live> = Clients.values.toList()

    fun Watch(Id: String, Listener: (JSONObject) -> Unit) {
        val Bucket = Watchers.getOrPut(Id) { CopyOnWriteArrayList() }
        if (!Bucket.contains(Listener)) {
            Bucket.add(Listener)
        }
    }

    fun Unwatch(Id: String, Listener: (JSONObject) -> Unit) {
        Watchers[Id]?.remove(Listener)
    }

    fun ActiveLabels(): String {
        val Names = Clients.values.map { Live -> Live.Label }.distinct()
        return if (Names.isEmpty()) "AndRove" else Names.joinToString(", ")
    }

    fun Open(Context: Context, Secret: AccountSecret, Options: LaunchOptions, Rejoins: Int = 0): Live {
        val AppContext = Context.applicationContext
        val Id = Secret.Record.Id
        val Generation = NextGeneration.getAndIncrement()
        val Previous = Clients.remove(Id)
        if (Previous != null) {
            Previous.UserLeft = true
            Previous.Process.Leave()
            VpnPool.Release(Id)
        }
        var Effective = Secret
        val Mode = Secret.Record.ProxyMode.ifBlank { "manual" }
        if (Mode == "dynamic") {
            val Cap = AppPrefs.MaxProfilesPerVpn(AppContext)
            val Assigned = VpnPool.Assign(AppContext, Id, Cap)
            if (Assigned == null) {
                val Msg = "No proxy capacity for ${Secret.Record.Label} (dynamic mode, max $Cap per VPN) — not started, real IP blocked"
                SessionLog.Append(AppContext, Id, Msg)
                throw IllegalStateException(Msg)
            }
            Effective = AccountSecret(Secret.Record.copy(Proxy = Assigned), Secret.Cookie)
        } else if (Mode == "direct") {
            Effective = AccountSecret(Secret.Record.copy(Proxy = ProxyRecord("socks5", "", 0, "", "")), Secret.Cookie)
        }
        val Log = StringBuilder()
        val Listeners = CopyOnWriteArrayList<(JSONObject) -> Unit>()
        val Pending = ArrayList<String>()
        lateinit var Opened: Live
        val Process = SessionProcess(AppContext, Effective, Options, { Frame ->
            val Current = Clients[Id]
            if (Current == null || Current.Generation != Generation) {
                return@SessionProcess
            }
            Note(Current, Frame)
            Dispatch(Id, Current.Listeners, Frame)
        }, { Code ->
            val Current = Clients[Id]
            if (Current == null || Current.Generation != Generation) {
                return@SessionProcess
            }
            synchronized(Current.Log) {
                Current.Log.append("worker exit $Code\n")
            }
            SessionLog.Append(Current.AppContext, Id, ExitWords(Code))
            Clients.remove(Id, Current)
            CollisionHost.Released(Id)
            VpnPool.Release(Id)
            SessionPresence.Down(AppContext)
            val Gone = JSONObject().put("kind", "notice").put("message", "worker exit $Code")
            Dispatch(Id, Listeners, Gone)
            if (ShouldRejoin(Current, Code)) {
                ScheduleRejoin(Current)
            }
        })
        Opened = Live(
            Generation = Generation,
            Secret = Secret,
            Options = Options,
            Process = Process,
            Log = Log,
            Summary = "starting ${Secret.Record.Label}",
            Listeners = Listeners,
            Pending = Pending,
            AppContext = AppContext,
            UserLeft = false,
            StopRejoin = false,
            FinishedOk = false,
            Ready = false,
            AutoexecSent = false,
            WasReady = false,
            LastTelemetry = "",
            Rejoins = Rejoins,
        )
        Clients[Id] = Opened
        if (Rejoins > 0) {
            synchronized(Opened.Log) {
                Opened.Log.append("rejoin $Rejoins\n")
            }
        }
        if (Previous == null) {
            SessionPresence.Up(AppContext)
        }
        Thread({ Process.Start() }, "AndRoveStart").start()
        Thread({
            while (true) {
                try {
                    Thread.sleep(40000)
                } catch (Ignored: InterruptedException) {
                    break
                }
                val Current = Clients[Id]
                if (Current == null || Current.Generation != Generation) {
                    break
                }
                if (Current.Ready && !Current.Options.JoinOnly && !Current.Options.ProxyCheckOnly) {
                    Current.Process.SubscribeWorld()
                }
            }
        }, "AndRoveWorld").start()
        return Opened
    }

    private fun Dispatch(Id: String, Extra: CopyOnWriteArrayList<(JSONObject) -> Unit>, Frame: JSONObject) {
        for (Listener in Extra) {
            Listener(Frame)
        }
        val Bucket = Watchers[Id] ?: return
        for (Listener in Bucket) {
            if (!Extra.contains(Listener)) {
                Listener(Frame)
            }
        }
    }

    fun StopAll(Context: Context) {
        for (Id in Clients.keys.toList()) {
            Leave(Context, Id)
        }
    }

    fun LaunchSaved(Context: Context): String {
        val Notes = ArrayList<String>()
        var SkippedProxy = 0
        var Started = 0
        val HomePlace = AppPrefs.HomePlaceId(Context)
        val HomeJob = AppPrefs.HomeJobId(Context)
        val HomePrivate = AppPrefs.HomePrivateLink(Context)
        val HomeSeconds = AppPrefs.HomeSeconds(Context)
        val Cap = AppPrefs.MaxProfilesPerVpn(Context)
        for (Record in AccountVault.List()) {
            if (Clients[Record.Id] != null) {
                Notes.add("${Record.Label}: already running")
                continue
            }
            val Secret = AccountVault.LoadSecret(Record.Id)
            if (Secret == null || Secret.Cookie.isBlank()) {
                Notes.add("${Record.Label}: no cookie")
                continue
            }
            val PlaceId = if (HomePlace > 0L) HomePlace else Record.LastPlaceId
            val JobId = if (HomeJob.isNotBlank()) HomeJob else Record.LastJobId
            val Private = if (HomePrivate.isNotBlank()) HomePrivate else Record.LastPrivate
            val Seconds = if (HomePlace > 0L || HomePrivate.isNotBlank()) HomeSeconds else Record.LastSeconds
            if (PlaceId <= 0L && Private.isBlank()) {
                Notes.add("${Record.Label}: set a place on the home tab")
                continue
            }
            try {
                Open(
                    Context,
                    Secret,
                    LaunchOptions(
                        PlaceId = PlaceId,
                        JobId = JobId,
                        PrivateLink = Private,
                        Sandbox = false,
                        Seconds = Seconds,
                        LuaMemoryMib = Record.LuaMemoryMib,
                        Physics = Record.Physics,
                        Lightweight = Record.Lightweight,
                        Afk = false,
                        AfkFps = null,
                        JoinOnly = false,
                        SaveGameDir = "",
                        PurchasesJson = "",
                        ProxyCheckOnly = false,
                        AutoRejoin = Record.AutoRejoin,
                    ),
                )
                Started += 1
                Notes.add("${Record.Label}: joining")
            } catch (Error: IllegalStateException) {
                SkippedProxy += 1
                Notes.add("${Record.Label}: ${Error.message}")
            } catch (Error: Exception) {
                Notes.add("${Record.Label}: ${Error.message ?: "failed"}")
            }
        }
        if (SkippedProxy > 0) {
            Notes.add("Skipped $SkippedProxy profile(s): no proxy capacity (max $Cap per VPN). Started $Started.")
        }
        return if (Notes.isEmpty()) "No profiles" else Notes.joinToString("
")
    }

    fun Leave(Context: Context, Id: String) {
        val Current = Clients[Id] ?: return
        Current.UserLeft = true
        Current.Process.Leave()
        ServiceSession.Start(Context.applicationContext, ActiveLabels())
    }

    fun SubmitScript(Id: String, Source: String): String {
        val Current = Clients[Id] ?: return "Join first, then run the script in that client"
        if (Current.Options.JoinOnly) {
            return "Join-only keeps no Luau VM, so this client cannot run scripts"
        }
        if (Current.Ready) {
            Current.Process.Execute(Source)
            Append(Current, "sent execute (${Source.length} bytes)")
            return "sent"
        }
        synchronized(Current.Pending) {
            Current.Pending.add(Source)
        }
        Append(Current, "queued execute until Luau is ready (${Source.length} bytes)")
        return "queued"
    }

    fun ExecuteQuiet(Id: String, Source: String) {
        val Current = Clients[Id] ?: return
        if (!Current.Ready || Current.Options.JoinOnly || Source.isBlank()) {
            return
        }
        Current.Process.Execute(Source)
    }

    fun AskMap(Id: String) {
        val Current = Clients[Id] ?: return
        if (!Current.Ready || Current.Options.JoinOnly) {
            return
        }
        Current.Process.Live("world.map", JSONObject().put("radius", 400).put("max_parts", 2000))
    }

    fun AskRoster(Id: String) {
        val Current = Clients[Id] ?: return
        if (!Current.Ready || Current.Options.JoinOnly) {
            return
        }
        Current.Process.Live("world.roster", JSONObject())
        Current.Process.Live("world.snapshot", JSONObject())
    }

    private fun Note(Current: Live, Frame: JSONObject) {
        if (Frame.optString("kind") == "telemetry") {
            val Data = Frame.optJSONObject("data")
            val ReadyNow = Data?.optBoolean("luau_ready") == true
            val Became = ReadyNow && !Current.WasReady
            Current.WasReady = ReadyNow
            if (!ReadyNow) {
                Current.Ready = false
            }
            if (Became) {
                OnReady(Current)
            }
        }
        if (Frame.optString("kind") == "finished") {
            val Report = Frame.optJSONObject("report")
            if (Report != null) {
                Current.FinishedOk = Report.optBoolean("ok")
                if (!Report.optBoolean("connect_retryable", true)) {
                    Current.StopRejoin = true
                }
                if (Report.optString("kick_message").isNotEmpty()) {
                    Current.StopRejoin = true
                }
                val Teleport = Report.optString("teleport_reason")
                if (Teleport == "hop_limit" || Teleport == "session_time_used" || Teleport == "account_check" || Teleport == "rate_limited" || Teleport == "rejected" || Teleport == "pending") {
                    Current.StopRejoin = true
                }
                if (Report.optBoolean("stopped_by_user")) {
                    Current.StopRejoin = true
                }
            }
        }
        synchronized(Current.Log) {
            val Line = FrameLine(Current, Frame)
            if (Line.isNotEmpty()) {
                Current.Log.append(Line)
                if (!Line.endsWith("\n")) {
                    Current.Log.append('\n')
                }
                if (Current.Log.length > 24000) {
                    Current.Log.delete(0, Current.Log.length - 18000)
                }
                SessionLog.Append(Current.AppContext, Current.Secret.Record.Id, Line)
                val Kind = Frame.optString("kind")
                if (Kind == "runtime" || Kind == "job" || Kind == "console") {
                    ScriptLog.Append(Current.AppContext, "${Current.Label}: $Line")
                }
            }
            val Summary = SummaryOf(Frame)
            if (Summary != null) {
                Current.Summary = Summary
            }
        }
        if (Current.Ready) {
            CollisionHost.Consider(Current)
            CollisionHost.Accept(Current.Secret.Record.Id, Frame)
        }
    }

    private fun OnReady(Current: Live) {
        if (Current.Options.JoinOnly || Current.Options.ProxyCheckOnly) {
            return
        }
        Current.Ready = true
        Current.Process.RequestWorld()
        CollisionHost.Consider(Current)
        Append(Current, "luau ready — requested world snapshot, map and subscription")
        if (!Current.AutoexecSent) {
            Current.AutoexecSent = true
            for (Record in ScriptStore.AutoexecSources()) {
                val Source = ScriptStore.Read(Record.Id)
                if (Source.isNotBlank()) {
                    Current.Process.Execute(Source)
                    Append(Current, "autoexec ${Record.Name} (${Source.length} bytes)")
                    ScriptLog.Append(Current.AppContext, "${Current.Label}: autoexec ${Record.Name}")
                }
            }
        }
        val Queued = synchronized(Current.Pending) {
            val Copy = ArrayList(Current.Pending)
            Current.Pending.clear()
            Copy
        }
        for (Source in Queued) {
            Current.Process.Execute(Source)
            Append(Current, "ran queued script (${Source.length} bytes)")
            ScriptLog.Append(Current.AppContext, "${Current.Label}: ran queued script (${Source.length} bytes)")
        }
    }

    private fun ShouldRejoin(Current: Live, Code: Int): Boolean {
        if (Current.UserLeft || Current.StopRejoin || Current.FinishedOk) {
            return false
        }
        if (!Current.Options.AutoRejoin || Current.Options.Sandbox || Current.Options.ProxyCheckOnly) {
            return false
        }
        if (Current.Rejoins >= 5) {
            return false
        }
        if (Code > 128 || Code < 0) {
            return false
        }
        if (Current.Process.LastError.isNotEmpty() && !Current.Ready) {
            return false
        }
        if (Code == 0 && Current.FinishedOk) {
            return false
        }
        return Current.Options.PlaceId > 0L || Current.Options.PrivateLink.isNotBlank()
    }

    private fun ExitWords(Code: Int): String {
        if (Code == 139) {
            return "worker killed by SIGSEGV (139). Send the log lines above: a \"rove: crash\" line shows where it died. Without \"rove: worker started\" it died before main."
        }
        if (Code > 128) {
            val Sig = Code - 128
            val Name = when (Sig) {
                6 -> "SIGABRT"
                4 -> "SIGILL"
                7 -> "SIGBUS"
                else -> "signal $Sig"
            }
            return "worker killed by $Name ($Code)"
        }
        return "worker exit $Code"
    }

    private fun ScheduleRejoin(Current: Live) {
        val WaitMs = 2000L * (Current.Rejoins + 1)
        Append(Current, "rejoin in ${WaitMs / 1000}s")
        Thread({
            try {
                Thread.sleep(WaitMs)
            } catch (Ignored: InterruptedException) {
                return@Thread
            }
            if (Clients.containsKey(Current.Secret.Record.Id)) {
                return@Thread
            }
            try {
                Open(Current.AppContext, Current.Secret, Current.Options, Current.Rejoins + 1)
            } catch (Error: IllegalStateException) {
                SessionLog.Append(Current.AppContext, Current.Secret.Record.Id, Error.message ?: "rejoin blocked: no proxy")
            }
        }, "AndRoveRejoin").start()
    }

    private fun Append(Current: Live, Text: String) {
        synchronized(Current.Log) {
            Current.Log.append(Text)
            Current.Log.append('\n')
        }
        SessionLog.Append(Current.AppContext, Current.Secret.Record.Id, Text)
    }

    private fun FrameLine(Current: Live, Frame: JSONObject): String {
        val Kind = Frame.optString("kind")
        return when (Kind) {
            "joined" -> Frame.toString(2)
            "telemetry" -> {
                val Data = Frame.optJSONObject("data") ?: return ""
                val Key = listOf(
                    Data.optString("phase"),
                    Data.optString("load_stage"),
                    Data.opt("luau_ready")?.toString().orEmpty(),
                    Data.optString("account"),
                    Data.opt("place_id")?.toString().orEmpty(),
                    Data.optString("job_id"),
                    Data.opt("world_nodes")?.toString().orEmpty(),
                ).joinToString("|")
                if (Key == Current.LastTelemetry) {
                    return ""
                }
                Current.LastTelemetry = Key
                "telemetry phase=${Data.optString("phase")} load=${Data.optString("load_stage")} luau_ready=${Data.opt("luau_ready")} account=${Data.optString("account")} place=${Data.opt("place_id")} job=${Data.optString("job_id")} world_nodes=${Data.opt("world_nodes")} rtt_ms=${Data.opt("rtt_ms")} rss=${Data.opt("rss_bytes")}"
            }
            "live_reply" -> {
                if (!Frame.optBoolean("ok")) {
                    "live ${Frame.optString("error")}"
                } else {
                    val Data = Frame.optJSONObject("data")
                    val Parts = Data?.optJSONArray("parts")
                    val Players = Data?.optJSONArray("players")
                    when {
                        Parts != null -> "replicated parts ${Parts.length()}"
                        Players != null -> "roster ${Players.length()}"
                        Data?.has("until_ms") == true -> "world subscription ${Data.opt("until_ms")}"
                        else -> ""
                    }
                }
            }
            "live_event" -> {
                val Name = Frame.optString("event")
                if (Name == "world" || Name.isEmpty()) "" else "event $Name"
            }
            "runtime" -> RuntimeLine(Frame.opt("reply"))
            "job" -> "job ${Frame.opt("reply")}"
            "error" -> "error ${Frame.optString("message")}"
            "notice" -> Frame.optString("message")
            "console" -> {
                val Text = Frame.optString("message").ifEmpty { Frame.optString("text") }.ifEmpty { Frame.optString("line") }
                if (Text.isEmpty()) "" else "console $Text"
            }
            "finished" -> {
                val Report = Frame.optJSONObject("report")
                if (Report == null) "finished ${Frame}" else "finished\n${Report.toString(2)}"
            }
            "proxy_check" -> Frame.toString()
            "clipboard" -> "clipboard ${Frame.optString("text")}"
            "save_progress" -> "save ${Frame.opt("progress")}"
            else -> if (Kind.isEmpty()) "" else ""
        }
    }

    private fun RuntimeLine(Reply: Any?): String {
        val Object = Reply as? JSONObject ?: return if (Reply == null) "" else "luau $Reply"
        val Lines = StringBuilder()
        val Output = Object.optString("output")
        if (Output.isNotEmpty()) {
            Lines.append(Output.trim())
        }
        val Text = Object.optString("text").ifEmpty { Object.optString("message") }
        if (Text.isNotEmpty()) {
            if (Lines.isNotEmpty()) Lines.append('\n')
            Lines.append(Text)
        }
        val Error = Object.optString("error")
        if (Error.isNotEmpty()) {
            if (Lines.isNotEmpty()) Lines.append('\n')
            Lines.append("error ").append(Error)
        }
        val Values = Object.optJSONArray("values")
        if (Values != null && Values.length() > 0) {
            if (Lines.isNotEmpty()) Lines.append('\n')
            Lines.append(Values.toString())
        }
        val Tasks = Object.optJSONArray("task_errors")
        if (Tasks != null) {
            for (Index in 0 until Tasks.length()) {
                if (Lines.isNotEmpty()) Lines.append('\n')
                Lines.append("error ").append(Tasks.opt(Index))
            }
        }
        val Console = Object.optJSONArray("console_events")
        if (Console != null) {
            for (Index in 0 until Console.length()) {
                val Event = Console.optJSONObject(Index) ?: continue
                val EventText = Event.optString("text").ifEmpty { Event.optString("message") }
                if (EventText.isEmpty()) continue
                if (Lines.isNotEmpty()) Lines.append('\n')
                Lines.append(EventText)
            }
        }
        return Lines.toString()
    }

    private fun SummaryOf(Frame: JSONObject): String? {
        return when (Frame.optString("kind")) {
            "telemetry" -> {
                val Data = Frame.optJSONObject("data") ?: return null
                val Proxy = Data.optJSONObject("proxy")
                val Via = if (Proxy != null && Proxy.optBoolean("active")) {
                    " · proxy ${Proxy.optString("scheme")} ${Proxy.optString("host")}:${Proxy.optInt("port")}"
                } else if (Data.optString("phase").isNotEmpty()) {
                    " · direct"
                } else {
                    ""
                }
                "phase ${Data.optString("phase")} · luau_ready ${Data.optBoolean("luau_ready")} · world_nodes ${Data.opt("world_nodes")} · rtt ${Data.opt("rtt_ms")}$Via"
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
            "joined" -> "joined place ${Frame.optLong("place_id")} as ${Frame.optString("user_name")}"
            else -> null
        }
    }
}

    fun SafeStopAll(Context: Context, WindowMinutes: Int = AppPrefs.SafeStopMinutes(Context)) {
        val Ids = Clients.keys.toList()
        if (Ids.isEmpty()) {
            return
        }
        val WindowMs = (WindowMinutes.coerceIn(1, 24 * 60) * 60_000L)
        val Delays = Ids.map { kotlin.random.Random.nextLong(0L, WindowMs + 1) }.sorted()
        val Shuffled = Ids.shuffled()
        Thread({
            val Start = System.currentTimeMillis()
            for (Index in Shuffled.indices) {
                val Wait = Delays[Index] - (System.currentTimeMillis() - Start)
                if (Wait > 0) {
                    try {
                        Thread.sleep(Wait)
                    } catch (Ignored: InterruptedException) {
                        break
                    }
                }
                Leave(Context, Shuffled[Index])
                VpnPool.Release(Shuffled[Index])
            }
        }, "AndRoveSafeStop").start()
    }


object SessionPresence {
    private val Count = AtomicLong(0)

    fun Up(Context: Context) {
        Count.incrementAndGet()
        if (RootKeepAlive.HasRoot() && !AppPrefs.NotificationsOn(Context)) {
            RootKeepAlive.SoftProtect()
        }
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

    fun Refresh(Context: Context) {
        if (Count.get() <= 0) {
            return
        }
        if (RootKeepAlive.HasRoot() && !AppPrefs.NotificationsOn(Context)) {
            RootKeepAlive.SoftProtect()
        }
        ServiceSession.Start(Context, SessionRegistry.ActiveLabels())
    }
}
