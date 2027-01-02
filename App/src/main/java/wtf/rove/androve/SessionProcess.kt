package wtf.rove.androve

import android.util.Log
import android.content.Context
import org.json.JSONObject
import java.io.BufferedReader
import java.io.File
import java.io.FileOutputStream
import java.io.InputStreamReader
import java.io.OutputStreamWriter
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicLong

/**
 * One Rove client process. Arguments match `terminal/src/backend.rs` `Backend::start`
 * and `desktop/src-tauri/src/instances.rs` `start_process`: `--worker`, credential
 * file, and `--proxy-file` so egress sends every byte (HTTPS, CDN, script HTTP,
 * script WebSockets, and the QUIC game connection via SOCKS5 UDP ASSOCIATE)
 * through that account's proxy.
 */
class SessionProcess(
    private val Context: Context,
    private val Account: AccountSecret,
    private val Options: LaunchOptions,
    private val OnFrame: (JSONObject) -> Unit,
    private val OnExit: (Int) -> Unit,
) {
    private var Process: Process? = null
    private var Writer: OutputStreamWriter? = null
    private val Stopped = AtomicBoolean(false)
    private var CookieFile: File? = null
    private var ProxyFile: File? = null
    private val NextLiveId = AtomicLong(1)
    @Volatile var LastError: String = ""

    fun Start() {
        val Binary = WorkerBinary.Locate(Context)
        if (!Binary.isFile) {
            LastError = "The Rove client worker is not in this install (${Binary.absolutePath})."
            OnFrame(JSONObject().put("kind", "error").put("message", LastError))
            OnExit(127)
            return
        }
        val Handoff = File(Context.filesDir, "Handoff")
        Handoff.mkdirs()
        Chmod(Handoff, 448)
        val Command = ArrayList<String>()
        Command.add(Binary.absolutePath)
        Command.add("--worker")
        Command.add("--seconds")
        Command.add(Options.Seconds.coerceIn(1, 2592000).toString())
        Command.add("--lua-memory-mib")
        Command.add(Options.LuaMemoryMib.coerceIn(8, 512).toString())
        if (Options.ProxyCheckOnly) {
            Command.add("--proxy-check")
        } else if (Options.Sandbox) {
            Command.add("--offline")
        } else if (Options.PrivateLink.isNotBlank()) {
            Command.add("--private-link")
            Command.add(Options.PrivateLink.trim())
        } else {
            if (Options.PlaceId <= 0L) {
                LastError = "Nothing to join: pick a place first"
                OnFrame(JSONObject().put("kind", "error").put("message", LastError))
                OnExit(2)
                return
            }
            Command.add("--place-id")
            Command.add(Options.PlaceId.toString())
            if (Options.JobId.isNotBlank()) {
                Command.add("--job-id")
                Command.add(Options.JobId.trim())
            }
        }
        if (Options.JoinOnly && !Options.ProxyCheckOnly && !Options.Sandbox) {
            Command.add("--join-only")
        }
        if (!Options.Sandbox && !Options.ProxyCheckOnly) {
            if (Account.Cookie.isEmpty()) {
                LastError = "That account has no saved sign-in"
                OnFrame(JSONObject().put("kind", "error").put("message", LastError))
                OnExit(2)
                return
            }
            val Cookie = File(Handoff, "${Account.Record.Id}.cookie")
            WritePrivate(Cookie, Account.Cookie)
            CookieFile = Cookie
            Command.add("--credential-file")
            Command.add(Cookie.absolutePath)
        }
        if (!Options.Physics) {
            Command.add("--no-physics")
        }
        if (Options.Lightweight) {
            Command.add("--lightweight")
        }
        if (Options.Afk) {
            Command.add("--afk")
        }
        val Fps = Options.AfkFps
        if (Fps != null) {
            Command.add("--afk-fps")
            Command.add(Fps.coerceIn(2, 30).toString())
        }
        if (Options.SaveGameDir.isNotBlank() && !Options.JoinOnly && !Options.ProxyCheckOnly) {
            Command.add("--save-game")
            Command.add(Options.SaveGameDir)
        }
        if (Options.PurchasesJson.isNotBlank() && !Options.JoinOnly && !Options.ProxyCheckOnly) {
            Command.add("--purchases")
            Command.add(Options.PurchasesJson)
        }
        val Mode = Account.Record.ProxyMode.ifBlank { "manual" }
        if (Mode == "dynamic" && Account.Record.Proxy.IsEmpty()) {
            LastError = "Dynamic proxy required but none assigned — refusing start (no real-IP fallback)"
            OnFrame(JSONObject().put("kind", "error").put("message", LastError))
            OnExit(3)
            return
        }
        if (Mode != "direct" && !Account.Record.Proxy.IsEmpty()) {
            val Proxy = File(Handoff, "${Account.Record.Id}.proxy")
            WritePrivate(Proxy, Account.Record.Proxy.FileText())
            ProxyFile = Proxy
            Command.add("--proxy-file")
            Command.add(Proxy.absolutePath)
        } else if (Mode == "manual" && Account.Record.Proxy.IsEmpty()) {
            // intentional direct route for manual with no host
        }
        val Route = when {
            Mode == "direct" || Account.Record.Proxy.IsEmpty() -> "route direct"
            else -> "route ${Account.Record.Proxy.Scheme}://${Account.Record.Proxy.Host}:${Account.Record.Proxy.Port} (mode=$Mode)"
        }
        OnFrame(JSONObject().put("kind", "notice").put("message", Route))
        val Data = DataRoot.Ensure(Context)
        if (Data == null) {
            OnFrame(JSONObject().put("kind", "error").put("message", "Rove data is not in this install (assets/RoveData/vendor/roblox-player-scripts-751). Run Tools/CopyData.sh and rebuild the APK. The worker will not sign in without it."))
        }
        val Builder = ProcessBuilder(Command)
        Builder.environment()["ROVE_TOLERATE_UNKNOWN_SETS"] = "1"
        Builder.environment()["ROVE_PROXY_ALLOW_PRIVATE"] = "1"
        if (ProxyFile != null) {
            Builder.environment()["ROVE_PROXY_REQUIRED"] = "1"
            Builder.environment()["HTTPS_PROXY"] = Account.Record.Proxy.Url()
            Builder.environment()["HTTP_PROXY"] = Account.Record.Proxy.Url()
            Builder.environment()["ALL_PROXY"] = Account.Record.Proxy.Url()
        }
        if (Data != null) {
            Builder.environment()["ROVE_DATA_ROOT"] = Data.absolutePath
        }
        DeviceIdentity.Apply(Builder.environment(), Account.Record.Device)
        // Rust threads default to 2 MiB; the client's deep call chains need more.
        // A thread that overflows its stack on Android dies with a bare SIGSEGV.
        Builder.environment()["RUST_MIN_STACK"] = (16 * 1024 * 1024).toString()
        Builder.redirectErrorStream(false)
        val Started = try {
            Builder.start()
        } catch (Error: Exception) {
            LastError = Error.message ?: "Could not start the Rove client"
            OnFrame(JSONObject().put("kind", "error").put("message", LastError))
            OnExit(127)
            return
        }
        Process = Started
        Writer = OutputStreamWriter(Started.outputStream, Charsets.UTF_8)
        Thread({
            ReadStream(Started.inputStream)
        }, "AndRoveStdout").start()
        Thread({
            val Errors = BufferedReader(InputStreamReader(Started.errorStream, Charsets.UTF_8))
            while (true) {
                val Line = try {
                    Errors.readLine()
                } catch (Error: java.io.IOException) {
                    null
                } ?: break
                if (Line.isNotBlank()) {
                    Deliver(JSONObject().put("kind", "notice").put("message", Line))
                }
            }
        }, "AndRoveStderr").start()
        Thread({
            val Code = try {
                Started.waitFor()
            } catch (Error: InterruptedException) {
                Started.destroy()
                -1
            }
            WipeHandoff()
            OnExit(Code)
        }, "AndRoveWait").start()
    }

    fun Send(Object: JSONObject) {
        val Out = Writer ?: return
        synchronized(Out) {
            try {
                Out.write(Object.toString())
                Out.write("\n")
                Out.flush()
            } catch (Error: java.io.IOException) {
                Log.w("AndRove", "worker is gone, request dropped", Error)
            }
        }
    }

    fun Execute(Source: String) {
        Send(JSONObject().put("op", "execute").put("source", ScriptApi.Source + "\n" + Source))
    }

    fun Live(Action: String, Args: JSONObject): Long {
        val Id = NextLiveId.getAndIncrement()
        Send(JSONObject().put("op", "live").put("id", Id).put("action", Action).put("args", Args))
        return Id
    }

    fun RequestWorld() {
        Live("world.snapshot", JSONObject())
        Live("world.map", JSONObject().put("radius", 400).put("max_parts", 2000))
        Live("world.roster", JSONObject())
        SubscribeWorld()
    }

    fun SubscribeWorld() {
        Live("world.subscribe", JSONObject().put("hz", 20).put("seconds", 55))
    }

    fun Leave() {
        if (!Stopped.compareAndSet(false, true)) {
            return
        }
        try {
            Send(JSONObject().put("op", "leave"))
        } catch (Ignored: Exception) {
        }
        Process?.destroy()
    }

    private fun Deliver(Frame: JSONObject) {
        try {
            OnFrame(Frame)
        } catch (Error: RuntimeException) {
            Log.e("AndRove", "could not handle a worker message: $Frame", Error)
        }
    }

    private fun ReadStream(Stream: java.io.InputStream) {
        val Reader = BufferedReader(InputStreamReader(Stream, Charsets.UTF_8))
        while (true) {
            val Line = try {
                Reader.readLine()
            } catch (Error: java.io.IOException) {
                null
            } ?: break
            if (Line.isBlank()) {
                continue
            }
            val Frame = try {
                JSONObject(Line)
            } catch (Ignored: Exception) {
                JSONObject().put("kind", "notice").put("message", Line)
            }
            Deliver(Frame)
        }
    }

    private fun WritePrivate(File: File, Text: String) {
        FileOutputStream(File).use { Out ->
            Out.write(Text.toByteArray(Charsets.UTF_8))
        }
        Chmod(File, 384)
    }

    private fun Chmod(File: File, Mode: Int) {
        try {
            android.system.Os.chmod(File.absolutePath, Mode)
        } catch (Ignored: Exception) {
            File.setReadable(false, false)
            File.setWritable(false, false)
            File.setExecutable(false, false)
            File.setReadable(true, true)
            File.setWritable(true, true)
            if (File.isDirectory) {
                File.setExecutable(true, true)
            }
        }
    }

    private fun WipeHandoff() {
        CookieFile?.let { Wipe(it) }
        ProxyFile?.let { Wipe(it) }
    }

    private fun Wipe(File: File) {
        if (!File.exists()) {
            return
        }
        val Length = File.length().toInt().coerceAtLeast(0)
        FileOutputStream(File).use { Out ->
            Out.write(ByteArray(Length))
        }
        File.delete()
    }
}
