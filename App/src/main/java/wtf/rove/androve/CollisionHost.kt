package wtf.rove.androve

import android.opengl.EGL14
import android.opengl.EGLConfig
import android.opengl.EGLContext
import android.opengl.EGLDisplay
import android.opengl.EGLSurface
import android.view.Surface
import frozen.engine.CFrame
import frozen.engine.Color3
import frozen.engine.Engine
import frozen.engine.Mode
import frozen.engine.Node
import frozen.engine.Vector3
import org.json.JSONArray
import org.json.JSONObject
import java.util.ArrayDeque
import java.util.Locale
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.ConcurrentLinkedQueue
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicInteger
import kotlin.math.abs
import kotlin.math.atan2
import kotlin.math.cos
import kotlin.math.sin
import kotlin.math.sqrt

/**
 * One FrozenEngine per joined profile that has Physics on (the default).
 * Each engine is created headless (`Engine(Mode.Offline, true)`) and keeps
 * stepping on its own thread. Start and Stop only set `Engine.Headless` on
 * that same object, so the world is not rebuilt and the switch is immediate.
 * Drawing uses the engine's Draw on that same thread. Only one profile has
 * Headless = false at a time. Steps take a process-wide lock: the engine's
 * job pool is shared and must be entered from one thread.
 *
 * Map rows are Rove world.map tuples: x, z, sx, sz, yaw degrees, top, color, flags.
 * Bit 0 is see-through, bit 1 is not solid, bit 2 is a spawn, bit 3 is liquid.
 * The map has no height, so each part is a 16-stud box hanging from its top.
 */
object CollisionHost {
    class Stroke {
        var AppliedKey: Int = 0
        var AppliedPlayers: Int = 0
        var BodyQuiet: Boolean = false
        var LastAsk: Long = 0
        var LastRoster: Long = 0
        var LastReport: Long = 0
        var LastGrounded: Boolean? = null
        var LastBlocked: Boolean? = null
        var LastDistance: Float = -1f
        var SentX: Float = 0f
        var SentZ: Float = 0f
        var SentYaw: Float = 999f
        var SentLeap: Boolean = false
        var LastStick: Long = 0
    }

    data class Block(
        val X: Float,
        val Z: Float,
        val Sx: Float,
        val Sz: Float,
        val Yaw: Float,
        val Top: Float,
        val Rgb: Int,
        val Flags: Int,
    )

    data class Body(val X: Float, val Y: Float, val Z: Float, val Name: String)

    data class Other(
        val UserId: Long,
        val Name: String,
        val X: Float,
        val Y: Float,
        val Z: Float,
    )

    /** Smooth path between sparse world snapshots. */
    private class Track {
        var FromX = 0f
        var FromY = 0f
        var FromZ = 0f
        var ToX = 0f
        var ToY = 0f
        var ToZ = 0f
        var FromNs = 0L
        var ToNs = 0L
        var Name = ""
        var Has = false

        fun Push(X: Float, Y: Float, Z: Float, Name: String, Now: Long) {
            if (!Has) {
                FromX = X; FromY = Y; FromZ = Z
                ToX = X; ToY = Y; ToZ = Z
                FromNs = Now; ToNs = Now
                this.Name = Name
                Has = true
                return
            }
            val Dx = X - ToX
            val Dy = Y - ToY
            val Dz = Z - ToZ
            if (Dx * Dx + Dy * Dy + Dz * Dz < 0.0004f) {
                this.Name = Name
                return
            }
            val Shown = Sample(Now)
            FromX = Shown[0]; FromY = Shown[1]; FromZ = Shown[2]
            FromNs = Now
            ToX = X; ToY = Y; ToZ = Z
            // Ease toward the new sample over ~70 ms (world.subscribe ~20 Hz).
            ToNs = Now + 70_000_000L
            this.Name = Name
        }

        fun Sample(Now: Long): FloatArray {
            if (!Has) return floatArrayOf(0f, 0f, 0f)
            val Span = (ToNs - FromNs).coerceAtLeast(1L)
            val T = ((Now - FromNs).toDouble() / Span.toDouble()).coerceIn(0.0, 1.25)
            // Ease out a little past 1.0 so late packets do not hard-stop.
            val U = if (T <= 1.0) T else 1.0 + (T - 1.0) * 0.35
            return floatArrayOf(
                (FromX + (ToX - FromX) * U).toFloat(),
                (FromY + (ToY - FromY) * U).toFloat(),
                (FromZ + (ToZ - FromZ) * U).toFloat(),
            )
        }
    }

    private class Snapshot {
        var Parts: List<Block> = emptyList()
        var Key: Int = 0
        var Body: Body? = null
        var Count: Int = 0
        var Players: List<Other> = emptyList()
        var PlayersKey: Int = 0
        val Path = Track()
    }

    private class PictureGl {
        private var Display: EGLDisplay = EGL14.EGL_NO_DISPLAY
        private var Context: EGLContext = EGL14.EGL_NO_CONTEXT
        private var Window: EGLSurface = EGL14.EGL_NO_SURFACE
        var Ready: Boolean = false
        var Wide: Int = 1
        var High: Int = 1

        fun Acquire(Target: Surface, Core: Engine): Boolean {
            if (Ready) {
                return true
            }
            val Found = EGL14.eglGetDisplay(EGL14.EGL_DEFAULT_DISPLAY)
            if (Found == EGL14.EGL_NO_DISPLAY) {
                return false
            }
            val Version = IntArray(2)
            if (!EGL14.eglInitialize(Found, Version, 0, Version, 1)) {
                return false
            }
            val Configs = arrayOfNulls<EGLConfig>(1)
            val Count = IntArray(1)
            val Chosen = EGL14.eglChooseConfig(
                Found,
                intArrayOf(
                    EGL14.EGL_RENDERABLE_TYPE, 0x40,
                    EGL14.EGL_RED_SIZE, 8,
                    EGL14.EGL_GREEN_SIZE, 8,
                    EGL14.EGL_BLUE_SIZE, 8,
                    EGL14.EGL_DEPTH_SIZE, 24,
                    EGL14.EGL_NONE,
                ),
                0,
                Configs,
                0,
                1,
                Count,
                0,
            )
            val Config = Configs[0]
            if (!Chosen || Count[0] <= 0 || Config == null) {
                return false
            }
            val Created = EGL14.eglCreateContext(
                Found,
                Config,
                EGL14.EGL_NO_CONTEXT,
                intArrayOf(EGL14.EGL_CONTEXT_CLIENT_VERSION, 3, EGL14.EGL_NONE),
                0,
            )
            val Drawn = EGL14.eglCreateWindowSurface(Found, Config, Target, intArrayOf(EGL14.EGL_NONE), 0)
            if (Created == EGL14.EGL_NO_CONTEXT || Drawn == EGL14.EGL_NO_SURFACE || !EGL14.eglMakeCurrent(Found, Drawn, Drawn, Created)) {
                if (Drawn != null && Drawn != EGL14.EGL_NO_SURFACE) {
                    EGL14.eglDestroySurface(Found, Drawn)
                }
                if (Created != null && Created != EGL14.EGL_NO_CONTEXT) {
                    EGL14.eglDestroyContext(Found, Created)
                }
                return false
            }
            Display = Found
            Context = Created
            Window = Drawn
            Ready = true
            Core.ContextLost()
            return true
        }

        fun Release() {
            if (!Ready) {
                return
            }
            EGL14.eglMakeCurrent(Display, EGL14.EGL_NO_SURFACE, EGL14.EGL_NO_SURFACE, EGL14.EGL_NO_CONTEXT)
            EGL14.eglDestroySurface(Display, Window)
            EGL14.eglDestroyContext(Display, Context)
            Display = EGL14.EGL_NO_DISPLAY
            Context = EGL14.EGL_NO_CONTEXT
            Window = EGL14.EGL_NO_SURFACE
            Ready = false
        }

        fun Swap() {
            EGL14.eglSwapBuffers(Display, Window)
        }
    }

    private class Seat(val Id: String) {
        val Lock = Object()
        val Jobs = ArrayDeque<(Engine) -> Unit>()
        @Volatile var Stop: Boolean = false
        @Volatile var Closed: Boolean = false
        @Volatile var Line: String = "Physics starting"
        val World = Snapshot()
        val Inbox = ConcurrentLinkedQueue<JSONObject>()
        val InboxCount = AtomicInteger(0)
        val Slot = Stroke()
        val Gl = PictureGl()
        lateinit var Worker: Thread

        fun Post(Do: (Engine) -> Unit): Boolean {
            synchronized(Lock) {
                if (Closed) {
                    return false
                }
                Jobs.addLast(Do)
                Lock.notifyAll()
                return true
            }
        }

        fun Start() {
            Worker = Thread({ Run() }, "AndRovePhysics")
            Worker.start()
        }

        fun Close() {
            synchronized(Lock) {
                Stop = true
                Lock.notifyAll()
            }
            if (::Worker.isInitialized && Thread.currentThread() !== Worker) {
                try {
                    Worker.join(4000)
                } catch (Ignored: InterruptedException) {
                }
            }
        }

        fun NextJob(WaitMs: Long): ((Engine) -> Unit)? {
            synchronized(Lock) {
                if (Jobs.isNotEmpty()) {
                    return Jobs.removeFirst()
                }
                if (Stop || Closed) {
                    Closed = true
                    return null
                }
                if (WaitMs > 0L) {
                    try {
                        Lock.wait(WaitMs)
                    } catch (Ignored: InterruptedException) {
                        Stop = true
                    }
                }
                if (Jobs.isNotEmpty()) {
                    return Jobs.removeFirst()
                }
                if (Stop) {
                    Closed = true
                }
                return null
            }
        }

        fun Run() {
            val Core = try {
                synchronized(StepGate) { Engine(Mode.Offline, true) }
            } catch (Error: Throwable) {
                Line = "Physics engine failed to start"
                synchronized(Lock) { Closed = true }
                return
            }
            try {
                synchronized(StepGate) { Boot(this, Core) }
                var Last = System.nanoTime()
                while (true) {
                    while (true) {
                        val Job = NextJob(0) ?: break
                        try {
                            synchronized(StepGate) { Job(Core) }
                        } catch (Ignored: Throwable) {
                        }
                    }
                    if (Closed) {
                        break
                    }
                    val Now = System.nanoTime()
                    val Elapsed = ((Now - Last) / 1e9f).coerceIn(0f, 0.25f)
                    Last = Now
                    val Drawing = !Core.Headless && Gl.Ready && SurfaceRef != null
                    synchronized(StepGate) {
                        Pump(this, Core, Drawing)
                        Sense(this, Core, Drawing)
                        Core.Step(Elapsed)
                        if (Drawing) {
                            Gl.Wide = SurfaceWide.coerceAtLeast(1)
                            Gl.High = SurfaceHigh.coerceAtLeast(1)
                            if (Core.Draw(Gl.Wide, Gl.High, Elapsed)) {
                                Gl.Swap()
                            }
                        }
                    }
                    val Pace = if (Drawing) 16_000_000L else 50_000_000L
                    var Spare = Pace - (System.nanoTime() - Now)
                    while (Spare > 1_000_000L && !Closed) {
                        val Before = System.nanoTime()
                        val Job = NextJob(Spare / 1_000_000L)
                        Spare -= System.nanoTime() - Before
                        if (Job == null) {
                            if (Closed) {
                                break
                            }
                            continue
                        }
                        try {
                            synchronized(StepGate) { Job(Core) }
                        } catch (Ignored: Throwable) {
                        }
                    }
                    if (Closed) {
                        break
                    }
                }
            } catch (Error: Throwable) {
                Line = "Physics stopped"
            } finally {
                try {
                    synchronized(StepGate) {
                        if (!Core.Headless) {
                            Core.Headless = true
                        }
                        if (Gl.Ready) {
                            Core.Draw(Gl.Wide.coerceAtLeast(1), Gl.High.coerceAtLeast(1), 0.016f)
                            Gl.Release()
                        }
                        Core.close()
                    }
                } catch (Ignored: Throwable) {
                }
                if (GlOwner == Id) {
                    GlOwner = null
                }
                synchronized(Lock) { Closed = true }
            }
        }
    }

    private val Gate = Object()
    private val StepGate = Object()
    private val Seats = ConcurrentHashMap<String, Seat>()
    private var Bridge: Surface? = null

    @Volatile var BoundId: String? = null
        private set

    @Volatile var ShownId: String? = null
        private set

    @Volatile var WantsPicture: Boolean = false
        private set

    @Volatile private var StatusNote: String = ""
    @Volatile private var SurfaceRef: Surface? = null
    @Volatile private var SurfaceWide: Int = 1
    @Volatile private var SurfaceHigh: Int = 1
    @Volatile private var GlOwner: String? = null
    @Volatile var Density: Float = 1f

    fun Consider(Current: SessionRegistry.Live) {
        val Id = Current.Secret.Record.Id
        if (!Current.Ready || Current.Options.JoinOnly || Current.Options.ProxyCheckOnly || !Current.Options.Physics) {
            if (!Current.Options.Physics || Current.Options.JoinOnly || Current.Options.ProxyCheckOnly) {
                Drop(Id)
            }
            return
        }
        val Metrics = Current.AppContext.resources.displayMetrics.density
        if (Metrics > 0f) {
            Density = Metrics
        }
        if (Seats.containsKey(Id)) {
            return
        }
        synchronized(Gate) {
            if (Seats.containsKey(Id) || !Current.Options.Physics) {
                return
            }
            val Created = Seat(Id)
            Seats[Id] = Created
            Created.Start()
        }
    }

    fun Sweep() {
        val Ids = HashSet<String>()
        for (Live in SessionRegistry.Running()) {
            Ids.add(Live.Secret.Record.Id)
            Consider(Live)
        }
        for (Id in Seats.keys.toList()) {
            if (Id !in Ids) {
                Drop(Id)
            }
        }
    }

    fun Released(Id: String) {
        Drop(Id)
    }

    fun Select(Id: String) {
        BoundId = Id
        StatusNote = ""
    }

    fun Show(Id: String) {
        val Live = SessionRegistry.Current(Id)
        if (Live == null || !Live.Ready) {
            StatusNote = "Join that profile first"
            return
        }
        if (!Live.Options.Physics) {
            StatusNote = "Physics is off for this profile, so it has no engine"
            return
        }
        Consider(Live)
        val Seat = Seats[Id]
        if (Seat == null) {
            StatusNote = "Physics engine is not running"
            return
        }
        StatusNote = ""
        WantsPicture = true
        BoundId = Id
        val Previous = GlOwner
        if (Previous != null && Previous != Id) {
            val Other = Seats[Previous]
            if (Other != null) {
                val Done = CountDownLatch(1)
                val Accepted = Other.Post { Core ->
                    GoHeadless(Other, Core, true)
                    Done.countDown()
                }
                if (Accepted) {
                    try {
                        Done.await(2, TimeUnit.SECONDS)
                    } catch (Ignored: InterruptedException) {
                    }
                }
            }
        }
        ShownId = Id
        Seat.Post { Core -> GoPicture(Seat, Core) }
    }

    fun Hide() {
        WantsPicture = false
        val Id = ShownId ?: return
        val Seat = Seats[Id] ?: return
        Seat.Post { Core -> GoHeadless(Seat, Core, false) }
    }

    fun Attach(Target: Surface, Wide: Int, High: Int) {
        Bridge?.release()
        Bridge = Target
        SurfaceRef = Target
        SurfaceWide = Wide.coerceAtLeast(1)
        SurfaceHigh = High.coerceAtLeast(1)
        if (!WantsPicture) {
            return
        }
        val Id = ShownId ?: return
        val Seat = Seats[Id] ?: return
        Seat.Post { Core -> GoPicture(Seat, Core) }
    }

    fun Resize(Wide: Int, High: Int) {
        SurfaceWide = Wide.coerceAtLeast(1)
        SurfaceHigh = High.coerceAtLeast(1)
    }

    fun Detach() {
        val Owner = GlOwner
        val Seat = if (Owner == null) null else Seats[Owner]
        if (Seat != null) {
            val Done = CountDownLatch(1)
            val Accepted = Seat.Post { Core ->
                GoHeadless(Seat, Core, true)
                Done.countDown()
            }
            if (Accepted) {
                try {
                    Done.await(3, TimeUnit.SECONDS)
                } catch (Ignored: InterruptedException) {
                }
            }
        }
        SurfaceRef = null
        Bridge?.release()
        Bridge = null
    }

    fun Touch(Pointer: Int, Phase: Int, X: Float, Y: Float) {
        if (!WantsPicture) {
            return
        }
        val Id = ShownId ?: return
        val Seat = Seats[Id] ?: return
        Seat.Post { Core -> Core.Touch(Pointer, Phase, X, Y) }
    }

    fun StatusOf(Id: String?): String {
        val Note = StatusNote
        val Seat = if (Id == null) null else Seats[Id]
        val Mine = when {
            Note.isNotEmpty() -> Note
            Seat != null -> Seat.Line
            Id == null -> "Pick a running profile"
            else -> "Physics is off for this profile, so it has no engine"
        }
        return "$Mine · physics engines ${Seats.size}"
    }

    fun Accept(Id: String, Frame: JSONObject) {
        val Seat = Seats[Id] ?: return
        val Kind = Frame.optString("kind")
        val Data = when (Kind) {
            "live_reply" -> if (Frame.optBoolean("ok")) Frame.optJSONObject("data") else null
            "live_event" -> if (Frame.optString("event") == "world") Frame.optJSONObject("data") else null
            else -> null
        } ?: return
        if (Data.optJSONArray("parts") == null && Data.optJSONObject("me") == null) {
            return
        }
        while (Seat.InboxCount.get() > 8) {
            if (Seat.Inbox.poll() != null) {
                Seat.InboxCount.decrementAndGet()
            } else {
                break
            }
        }
        Seat.Inbox.add(Data)
        Seat.InboxCount.incrementAndGet()
    }

    private fun Drop(Id: String) {
        val Seat = Seats.remove(Id) ?: return
        if (ShownId == Id) {
            ShownId = null
            WantsPicture = false
        }
        if (BoundId == Id) {
            BoundId = null
        }
        Seat.Close()
    }

    private fun GoPicture(Seat: Seat, Core: Engine) {
        if (ShownId != Seat.Id || !WantsPicture) {
            return
        }
        val Target = SurfaceRef ?: return
        if (!Seat.Gl.Ready) {
            if (GlOwner != null && GlOwner != Seat.Id) {
                return
            }
            if (!Seat.Gl.Acquire(Target, Core)) {
                Seat.Line = "Picture needs OpenGL ES 3.0"
                return
            }
            GlOwner = Seat.Id
        }
        Seat.Gl.Wide = SurfaceWide
        Seat.Gl.High = SurfaceHigh
        Core.InterfaceScale(Density)
        Core.Quality(0.7f, 18f, false, 450f)
        Core.Controls(true, true)
        Core.Headless = false
    }

    private fun GoHeadless(Seat: Seat, Core: Engine, ReleaseGl: Boolean) {
        val WasDrawing = !Core.Headless
        Core.Controls(false, false)
        Core.Headless = true
        if (WasDrawing) {
            if (Seat.Gl.Ready) {
                Core.Draw(Seat.Gl.Wide.coerceAtLeast(1), Seat.Gl.High.coerceAtLeast(1), 0.016f)
            }
            SessionRegistry.ExecuteQuiet(
                Seat.Id,
                "AndRove.Move(0, 0)\nlocal Cam = workspace.CurrentCamera\nif Cam then Cam.CameraType = Enum.CameraType.Custom end\n",
            )
        }
        if (ReleaseGl && Seat.Gl.Ready) {
            Seat.Gl.Release()
            if (GlOwner == Seat.Id) {
                GlOwner = null
            }
        }
    }

    private fun Boot(Seat: Seat, Core: Engine) {
        Core.OnPrint = { _, _ -> }
        val Light = Core.Service("Lighting")
        if (Light != null) {
            Light["Ambient"] = Color3(0.55f, 0.55f, 0.6f)
            Light["OutdoorAmbient"] = Color3(0.45f, 0.45f, 0.5f)
            Light["Brightness"] = 2
            Light["ClockTime"] = 14
        }
        Core.Controls(false, false)
        val Record = SessionRegistry.Current(Seat.Id)?.Secret?.Record
        val User = if (Record == null || Record.UserId == 0L) 1.0 else Record.UserId.toDouble()
        val Name = Record?.UserName?.ifBlank { null } ?: Record?.Label ?: "Player"
        Core.Join(User, Name)
        SessionRegistry.AskMap(Seat.Id)
    }

    private fun Pump(Seat: Seat, Core: Engine, Drawing: Boolean) {
        Drain(Seat)
        Apply(Seat, Core)
        ApplyPlayers(Seat, Core)
        Place(Seat, Core)
        Quiet(Seat, Core)
        if (Drawing) {
            Steer(Seat, Core)
        }
        val Now = System.nanoTime()
        if (Now - Seat.Slot.LastAsk > 2_000_000_000L) {
            Seat.Slot.LastAsk = Now
            SessionRegistry.AskMap(Seat.Id)
        }
        if (Now - Seat.Slot.LastRoster > 1_500_000_000L) {
            Seat.Slot.LastRoster = Now
            SessionRegistry.AskRoster(Seat.Id)
        }
    }

    private fun Sense(Seat: Seat, Core: Engine, Drawing: Boolean) {
        val Here = Seat.World.Body
        if (Here == null) {
            Seat.Line = if (Drawing) "rendering · waiting for the character" else "headless · waiting for the character"
            return
        }
        Quiet(Seat, Core)
        val From = Vector3(Here.X, Here.Y + 4f, Here.Z)
        val Down = Core.RayCast(From, Vector3(0f, -30f, 0f))
        val Grounded: Boolean
        val Distance: Float
        val Normal = if (Down == null) {
            Grounded = false
            Distance = -1f
            Vector3(0f, 1f, 0f)
        } else {
            Distance = Here.Y + 4f - Down.Position.Y
            Grounded = Down.Normal.Y > 0.45f && Distance < 8f
            Down.Normal
        }
        var Blocked = false
        val Chest = Vector3(Here.X, Here.Y, Here.Z)
        val Sides = arrayOf(Vector3(2.6f, 0f, 0f), Vector3(-2.6f, 0f, 0f), Vector3(0f, 0f, 2.6f), Vector3(0f, 0f, -2.6f))
        for (Dir in Sides) {
            val Hit = Core.RayCast(Chest, Dir) ?: continue
            val Travel = sqrt(
                (Hit.Position.X - Chest.X) * (Hit.Position.X - Chest.X) +
                    (Hit.Position.Y - Chest.Y) * (Hit.Position.Y - Chest.Y) +
                    (Hit.Position.Z - Chest.Z) * (Hit.Position.Z - Chest.Z),
            )
            if (Hit.Normal.Y < 0.5f && Travel < 2.3f) {
                Blocked = true
                break
            }
        }
        val ModeWord = if (Drawing) "rendering" else "headless"
        val GroundWord = if (Grounded) "grounded ${String.format(Locale.US, "%.1f", Distance)} studs" else "in the air"
        Seat.Line = "$ModeWord · $GroundWord · ${if (Blocked) "blocked" else "clear"} · parts ${Seat.World.Count}"
        val Now = System.nanoTime()
        val Moved = Seat.Slot.LastDistance < 0f || abs(Distance - Seat.Slot.LastDistance) > 0.4f
        if (Seat.Slot.LastGrounded != Grounded || Seat.Slot.LastBlocked != Blocked || Moved || Now - Seat.Slot.LastReport > 1_000_000_000L) {
            Seat.Slot.LastGrounded = Grounded
            Seat.Slot.LastBlocked = Blocked
            Seat.Slot.LastDistance = Distance
            Seat.Slot.LastReport = Now
            val Source = String.format(
                Locale.US,
                "local Env = (type(getgenv) == \"function\" and getgenv()) or _G\n" +
                    "if type(Env.AndRove) == \"table\" then\n" +
                    "  Env.AndRove.Collision = {Grounded = %s, Distance = %.3f, Blocked = %s, NormalX = %.3f, NormalY = %.3f, NormalZ = %.3f, Parts = %d}\n" +
                    "end",
                if (Grounded) "true" else "false",
                if (Distance < 0f) -1.0 else Distance.toDouble(),
                if (Blocked) "true" else "false",
                Normal.X.toDouble(),
                Normal.Y.toDouble(),
                Normal.Z.toDouble(),
                Seat.World.Count,
            )
            SessionRegistry.ExecuteQuiet(Seat.Id, Source)
        }
    }

    private fun Drain(Seat: Seat) {
        while (true) {
            val Data = Seat.Inbox.poll() ?: break
            Seat.InboxCount.decrementAndGet()
            val Parts = Data.optJSONArray("parts")
            if (Parts != null) {
                val Rows = ArrayList<Block>(Parts.length())
                for (Index in 0 until Parts.length()) {
                    val Row = Parts.optJSONArray(Index) ?: continue
                    if (Row.length() < 8) {
                        continue
                    }
                    Rows.add(
                        Block(
                            X = Num(Row, 0),
                            Z = Num(Row, 1),
                            Sx = Num(Row, 2).coerceAtLeast(0.5f),
                            Sz = Num(Row, 3).coerceAtLeast(0.5f),
                            Yaw = Num(Row, 4),
                            Top = Num(Row, 5),
                            Rgb = Row.optInt(6, 0xA3A2A5),
                            Flags = Row.optInt(7, 0),
                        ),
                    )
                }
                Seat.World.Parts = Rows
                Seat.World.Key = Parts.toString().hashCode()
                Seat.World.Count = Data.optInt("count", Rows.size)
            }
            val Me = Data.optJSONObject("me")
            if (Me != null) {
                val Pos = Me.optJSONArray("pos")
                if (Pos != null && Pos.length() >= 3) {
                    val Bx = Num(Pos, 0)
                    val By = Num(Pos, 1)
                    val Bz = Num(Pos, 2)
                    val Bn = Me.optString("name")
                    Seat.World.Body = Body(Bx, By, Bz, Bn)
                    Seat.World.Path.Push(Bx, By, Bz, Bn, System.nanoTime())
                }
            }
            val Players = Data.optJSONArray("players")
            if (Players != null) {
                val Rows = ArrayList<Other>(Players.length())
                for (Index in 0 until Players.length()) {
                    val Row = Players.optJSONObject(Index) ?: continue
                    val Pos = Row.optJSONArray("pos") ?: Row.optJSONArray("position")
                    if (Pos == null || Pos.length() < 3) {
                        continue
                    }
                    val UserId = when {
                        Row.has("user_id") -> Row.optLong("user_id")
                        Row.has("userId") -> Row.optLong("userId")
                        Row.has("id") -> Row.optLong("id")
                        else -> Index.toLong()
                    }
                    val Name = Row.optString("name").ifEmpty { Row.optString("username") }.ifEmpty { "Player" }
                    Rows.add(Other(UserId, Name, Num(Pos, 0), Num(Pos, 1), Num(Pos, 2)))
                }
                Seat.World.Players = Rows
                Seat.World.PlayersKey = Players.toString().hashCode()
            }
        }
    }

    private fun ApplyPlayers(Seat: Seat, Core: Engine) {
        if (Seat.World.PlayersKey == 0 || Seat.World.PlayersKey == Seat.Slot.AppliedPlayers) {
            return
        }
        Seat.Slot.AppliedPlayers = Seat.World.PlayersKey
        val Space = Core.Workspace
        Space.Find("AndRovePlayers")?.Destroy()
        val Folder = Space.Add("Folder", "Name" to "AndRovePlayers")
        val LocalId = SessionRegistry.Current(Seat.Id)?.Secret?.Record?.UserId ?: 0L
        for (Who in Seat.World.Players) {
            if (LocalId != 0L && Who.UserId == LocalId) {
                continue
            }
            val Model = Folder.Add("Model", "Name" to Who.Name.ifBlank { "Player" })
            fun Part(Name: String, Size: Vector3, OffsetY: Float, Color: Color3) {
                Model.Add(
                    "Part",
                    "Name" to Name,
                    "Size" to Size,
                    "CFrame" to CFrame(Vector3(Who.X, Who.Y + OffsetY, Who.Z)),
                    "Anchored" to true,
                    "CanCollide" to false,
                    "CanQuery" to false,
                    "CastShadow" to false,
                    "Color" to Color,
                    "Material" to "Plastic",
                )
            }
            Part("Head", Vector3(1.2f, 1.2f, 1.2f), 2.5f, Color3(0.95f, 0.8f, 0.65f))
            Part("Torso", Vector3(2f, 2f, 1f), 1.0f, Color3(0.2f, 0.45f, 0.85f))
            Part("LeftArm", Vector3(1f, 2f, 1f), 1.0f, Color3(0.95f, 0.8f, 0.65f))
            Part("RightArm", Vector3(1f, 2f, 1f), 1.0f, Color3(0.95f, 0.8f, 0.65f))
            Part("LeftLeg", Vector3(1f, 2f, 1f), -1.0f, Color3(0.25f, 0.35f, 0.25f))
            Part("RightLeg", Vector3(1f, 2f, 1f), -1.0f, Color3(0.25f, 0.35f, 0.25f))
        }
    }

    private fun Apply(Seat: Seat, Core: Engine) {
        if (Seat.World.Key == 0 || Seat.World.Key == Seat.Slot.AppliedKey) {
            return
        }
        Seat.Slot.AppliedKey = Seat.World.Key
        val Space = Core.Workspace
        Space.Find("AndRoveMap")?.Destroy()
        val Folder = Space.Add("Folder", "Name" to "AndRoveMap")
        val Thick = 16f
        for (Row in Seat.World.Parts) {
            val Radians = Math.toRadians((-Row.Yaw).toDouble())
            val Half = Radians / 2.0
            val Frame = CFrame(
                Vector3(Row.X, Row.Top - Thick / 2f, Row.Z),
                0f,
                sin(Half).toFloat(),
                0f,
                cos(Half).toFloat(),
            )
            val Liquid = (Row.Flags and 8) != 0
            val Solid = (Row.Flags and 2) == 0 && !Liquid
            val See = (Row.Flags and 1) != 0
            val Red = ((Row.Rgb shr 16) and 255) / 255f
            val Green = ((Row.Rgb shr 8) and 255) / 255f
            val Blue = (Row.Rgb and 255) / 255f
            Folder.Add(
                "Part",
                "Name" to if ((Row.Flags and 4) != 0) "Spawn" else "Part",
                "Size" to Vector3(Row.Sx, Thick, Row.Sz),
                "CFrame" to Frame,
                "Anchored" to true,
                "CanCollide" to Solid,
                "CanQuery" to Solid,
                "CastShadow" to false,
                "Color" to Color3(Red, Green, Blue),
                "Material" to when {
                    Liquid -> "Water"
                    See -> "Glass"
                    Red > 0.35f && Green > 0.45f && Blue < 0.35f -> "Grass"
                    Red > 0.5f && Green > 0.45f && Blue > 0.35f -> "Sand"
                    Red < 0.35f && Green < 0.35f && Blue < 0.35f -> "Slate"
                    else -> "Plastic"
                },
                "Transparency" to if (See || Liquid) 0.45 else 0.0,
            )
        }
    }

    private fun Place(Seat: Seat, Core: Engine) {
        if (Seat.World.Body == null) {
            return
        }
        val Root = RootOf(Core) ?: return
        val Smooth = Seat.World.Path.Sample(System.nanoTime())
        Root["CFrame"] = CFrame(Vector3(Smooth[0], Smooth[1], Smooth[2]))
    }

    private fun Quiet(Seat: Seat, Core: Engine) {
        if (Seat.Slot.BodyQuiet) {
            return
        }
        val Character = Core.LocalPlayer?.get("Character") as? Node ?: return
        for (Child in Character.Children) {
            if (Child.IsA("BasePart")) {
                Child["CanCollide"] = false
                Child["CanQuery"] = false
            }
        }
        Seat.Slot.BodyQuiet = true
    }

    private fun Steer(Seat: Seat, Core: Engine) {
        val Character = Core.LocalPlayer?.get("Character") as? Node ?: return
        val Humanoid = Character.Find("Humanoid") ?: return
        val Way = Humanoid["MoveDirection"] as? Vector3 ?: Vector3()
        val Leap = Humanoid["Jump"] as? Boolean ?: false
        val Yaw = CameraYaw(Core)
        val ForwardX = -sin(Yaw)
        val ForwardZ = -cos(Yaw)
        val RightX = cos(Yaw)
        val RightZ = -sin(Yaw)
        val Forward = Way.X * ForwardX + Way.Z * ForwardZ
        val Right = Way.X * RightX + Way.Z * RightZ
        var StickX = Right
        var StickZ = -Forward
        val Length = sqrt(StickX * StickX + StickZ * StickZ)
        if (Length < 0.08f) {
            StickX = 0f
            StickZ = 0f
        } else if (Length > 1f) {
            StickX /= Length
            StickZ /= Length
        }
        val Now = System.nanoTime()
        val SameStick = abs(StickX - Seat.Slot.SentX) < 0.08f && abs(StickZ - Seat.Slot.SentZ) < 0.08f
        val SameYaw = abs(Yaw - Seat.Slot.SentYaw) < 0.12f
        val Rising = Leap && !Seat.Slot.SentLeap
        if (!Rising && SameStick && SameYaw) {
            Seat.Slot.SentLeap = Leap
            return
        }
        if (!Rising && Now - Seat.Slot.LastStick < 90_000_000L) {
            return
        }
        Seat.Slot.LastStick = Now
        Seat.Slot.SentX = StickX
        Seat.Slot.SentZ = StickZ
        Seat.Slot.SentYaw = Yaw
        Seat.Slot.SentLeap = Leap
        val JumpLine = if (Rising) "AndRove.Jump()\n" else ""
        val CameraLine = if (StickX == 0f && StickZ == 0f) {
            "local Cam = workspace.CurrentCamera\nif Cam then Cam.CameraType = Enum.CameraType.Custom end\n"
        } else {
            String.format(
                Locale.US,
                "local Cam = workspace.CurrentCamera\n" +
                    "local Plr = game:GetService(\"Players\").LocalPlayer\n" +
                    "local Root = Plr.Character and Plr.Character:FindFirstChild(\"HumanoidRootPart\")\n" +
                    "if Cam and Root then\n" +
                    "  local Yaw = math.rad(%.2f)\n" +
                    "  local Eye = Root.Position + Vector3.new(0, 2, 0)\n" +
                    "  local Look = Vector3.new(-math.sin(Yaw), 0, -math.cos(Yaw))\n" +
                    "  Cam.CameraType = Enum.CameraType.Scriptable\n" +
                    "  Cam.CFrame = CFrame.lookAt(Eye - Look * 12, Eye + Vector3.new(0, 0.4, 0))\n" +
                    "end\n",
                Math.toDegrees(Yaw.toDouble()),
            )
        }
        val Source = String.format(Locale.US, "AndRove.Move(%.3f, %.3f)\n%s%s", StickX.toDouble(), StickZ.toDouble(), JumpLine, CameraLine)
        SessionRegistry.ExecuteQuiet(Seat.Id, Source)
    }

    private fun CameraYaw(Core: Engine): Float {
        val Camera = Core.Service("Workspace")?.get("CurrentCamera") as? Node ?: return 0f
        val Place = Camera["CFrame"] as? CFrame ?: return 0f
        val Zx = 2f * (Place.Qx * Place.Qz + Place.Qw * Place.Qy)
        val Zz = 1f - 2f * (Place.Qx * Place.Qx + Place.Qy * Place.Qy)
        return atan2(Zx, Zz)
    }

    private fun RootOf(Core: Engine): Node? {
        val Character = Core.LocalPlayer?.get("Character") as? Node ?: return null
        return Character.Find("HumanoidRootPart")
    }

    private fun Num(Row: JSONArray, Index: Int): Float {
        val Value = Row.opt(Index)
        return if (Value is Number) Value.toFloat() else 0f
    }
}
