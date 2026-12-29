package wtf.rove.androve

import frozen.engine.CFrame
import frozen.engine.Color3
import frozen.engine.Engine
import frozen.engine.Mode
import frozen.engine.Node
import frozen.engine.Vector3
import org.json.JSONArray
import org.json.JSONObject
import java.util.Locale
import java.util.concurrent.ConcurrentLinkedQueue
import java.util.concurrent.atomic.AtomicInteger
import kotlin.math.abs
import kotlin.math.atan2
import kotlin.math.cos
import kotlin.math.sin
import kotlin.math.sqrt

/**
 * One FrozenEngine for one running profile. The picture is a FrozenView the
 * preview tab opens itself. While that picture is closed the same engine still
 * steps on a background thread and raycasts the replicated map. A second
 * engine is never started.
 *
 * Map rows are Rove world.map tuples: x, z, sx, sz, yaw degrees, top, color, flags.
 * Bit 0 is see-through, bit 1 is not solid, bit 2 is a spawn, bit 3 is liquid.
 * The map has no height, so each part is a 16-stud box hanging from its top.
 */
object CollisionHost {
    class Stroke {
        var AppliedKey: Int = 0
        var BodyQuiet: Boolean = false
        var LastAsk: Long = 0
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

    private class Snapshot {
        var Parts: List<Block> = emptyList()
        var Key: Int = 0
        var Body: Body? = null
        var Count: Int = 0
    }

    private val Gate = Object()
    private val Queue = ConcurrentLinkedQueue<JSONObject>()
    private val Queued = AtomicInteger(0)
    private val World = Snapshot()

    @Volatile var BoundId: String? = null
        private set

    @Volatile var Generation: Int = 0
        private set

    @Volatile var WantsPicture: Boolean = false

    @Volatile var PictureLive: Boolean = false

    @Volatile var Status: String = "Collision idle"

    private var Headless: Thread? = null
    @Volatile private var HeadlessStop: Boolean = false

    fun Consider(Current: SessionRegistry.Live) {
        if (!Current.Ready || Current.Options.JoinOnly) {
            return
        }
        if (BoundId == null) {
            Bind(Current.Secret.Record.Id)
        }
    }

    fun Bind(Id: String) {
        val Restart = synchronized(Gate) {
            if (BoundId == Id) {
                return
            }
            BoundId = Id
            Generation++
            Queue.clear()
            Queued.set(0)
            World.Parts = emptyList()
            World.Key = 0
            World.Body = null
            World.Count = 0
            !PictureLive
        }
        Status = "Collision waiting for the world"
        SessionRegistry.AskMap(Id)
        if (Restart) {
            StopHeadless { StartHeadless() }
        }
    }

    fun Released(Id: String) {
        if (BoundId != Id) {
            return
        }
        WantsPicture = false
        synchronized(Gate) {
            if (BoundId != Id) {
                return
            }
            BoundId = null
            Generation++
            Queue.clear()
            Queued.set(0)
        }
        Status = "Profile left — collision stopped"
        StopHeadless {
            val Next = SessionRegistry.Running().firstOrNull { Live -> Live.Ready && !Live.Options.JoinOnly }
            if (Next != null && BoundId == null) {
                Bind(Next.Secret.Record.Id)
            }
        }
    }

    fun Accept(Id: String, Frame: JSONObject) {
        if (Id != BoundId) {
            return
        }
        val Kind = Frame.optString("kind")
        val Data = when (Kind) {
            "live_reply" -> if (Frame.optBoolean("ok")) Frame.optJSONObject("data") else null
            "live_event" -> if (Frame.optString("event") == "world") Frame.optJSONObject("data") else null
            else -> null
        } ?: return
        if (Data.optJSONArray("parts") == null && Data.optJSONObject("me") == null) {
            return
        }
        while (Queued.get() > 12) {
            if (Queue.poll() != null) {
                Queued.decrementAndGet()
            } else {
                break
            }
        }
        Queue.add(Data)
        Queued.incrementAndGet()
    }

    fun Holds(Id: String?, Ticket: Int): Boolean {
        return Id != null && Id == BoundId && Ticket == Generation
    }

    fun StartHeadless() {
        synchronized(Gate) {
            if (PictureLive || Headless != null || BoundId == null) {
                return
            }
            HeadlessStop = false
            val Ticket = Generation
            val Id = BoundId
            Headless = Thread({
                RunHeadless(Ticket, Id)
            }, "AndRoveCollision").also { Worker -> Worker.start() }
        }
    }

    fun StopHeadless(Then: () -> Unit) {
        val Worker = synchronized(Gate) {
            HeadlessStop = true
            val Running = Headless
            Headless = null
            Running
        }
        if (Worker == null) {
            Then()
            return
        }
        Thread({
            try {
                Worker.join(8000)
            } catch (Ignored: InterruptedException) {
            }
            Then()
        }, "AndRovePreviewJoin").start()
    }

    fun Boot(Core: Engine, Showing: Boolean, Id: String) {
        Core.OnPrint = { _, _ -> }
        val Light = Core.Service("Lighting")
        if (Light != null) {
            Light["Ambient"] = Color3(0.55f, 0.55f, 0.6f)
            Light["OutdoorAmbient"] = Color3(0.45f, 0.45f, 0.5f)
            Light["Brightness"] = 2
            Light["ClockTime"] = 14
        }
        if (Showing) {
            Core.Quality(0.7f, 18f, false, 450f)
            Core.Controls(true, true)
        } else {
            Core.Controls(false, false)
        }
        val Record = SessionRegistry.Current(Id)?.Secret?.Record
        val User = if (Record == null || Record.UserId == 0L) 1.0 else Record.UserId.toDouble()
        val Name = Record?.UserName?.ifBlank { null } ?: Record?.Label ?: "Player"
        Core.Join(User, Name)
    }

    fun Sense(Core: Engine, Showing: Boolean, Slot: Stroke) {
        Drain()
        val Here = World.Body
        val Id = BoundId
        if (Here == null || Id == null) {
            Status = if (Id == null) "Collision idle" else "Collision waiting for the character"
            return
        }
        Quiet(Core, Slot)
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
        val ModeWord = if (Showing) "rendering" else "headless"
        val GroundWord = if (Grounded) "grounded ${String.format(Locale.US, "%.1f", Distance)} studs" else "in the air"
        Status = "$ModeWord · $GroundWord · ${if (Blocked) "blocked" else "clear"} · parts ${World.Count}"
        val Now = System.nanoTime()
        val Moved = Slot.LastDistance < 0f || abs(Distance - Slot.LastDistance) > 0.4f
        if (Slot.LastGrounded != Grounded || Slot.LastBlocked != Blocked || Moved || Now - Slot.LastReport > 1_000_000_000L) {
            Slot.LastGrounded = Grounded
            Slot.LastBlocked = Blocked
            Slot.LastDistance = Distance
            Slot.LastReport = Now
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
                World.Count,
            )
            SessionRegistry.ExecuteQuiet(Id, Source)
        }
    }

    fun Pump(Core: Engine, Showing: Boolean, Slot: Stroke) {
        Drain()
        val Id = BoundId ?: return
        Apply(Core, Slot)
        Place(Core)
        Quiet(Core, Slot)
        if (Showing) {
            Steer(Core, Id, Slot)
        }
        val Now = System.nanoTime()
        if (Now - Slot.LastAsk > 3_000_000_000L) {
            Slot.LastAsk = Now
            SessionRegistry.AskMap(Id)
        }
    }

    private fun RunHeadless(Ticket: Int, Id: String?) {
        if (Id == null) {
            return
        }
        val Core = try {
            Engine(Mode.Offline)
        } catch (Error: Throwable) {
            Status = "Collision engine failed to start"
            synchronized(Gate) {
                if (Headless === Thread.currentThread()) {
                    Headless = null
                }
            }
            return
        }
        val Slot = Stroke()
        try {
            Boot(Core, false, Id)
            var Last = System.nanoTime()
            while (!HeadlessStop && Holds(Id, Ticket)) {
                val Now = System.nanoTime()
                val Elapsed = ((Now - Last) / 1e9f).coerceIn(0f, 0.25f)
                Last = Now
                Pump(Core, false, Slot)
                Sense(Core, false, Slot)
                Core.Step(Elapsed)
                val Spent = (System.nanoTime() - Now) / 1_000_000
                val Rest = 50L - Spent
                if (Rest > 0L) {
                    Thread.sleep(Rest)
                }
            }
        } catch (Ignored: InterruptedException) {
        } catch (Error: Throwable) {
            Status = "Collision stopped"
        } finally {
            try {
                Core.close()
            } catch (Ignored: Throwable) {
            }
            synchronized(Gate) {
                if (Headless === Thread.currentThread()) {
                    Headless = null
                }
            }
        }
    }

    private fun Drain() {
        synchronized(Gate) {
            while (true) {
                val Data = Queue.poll() ?: break
                Queued.decrementAndGet()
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
                    World.Parts = Rows
                    World.Key = Parts.toString().hashCode()
                    World.Count = Data.optInt("count", Rows.size)
                }
                val Me = Data.optJSONObject("me") ?: continue
                val Pos = Me.optJSONArray("pos") ?: continue
                if (Pos.length() < 3) {
                    continue
                }
                World.Body = Body(Num(Pos, 0), Num(Pos, 1), Num(Pos, 2), Me.optString("name"))
            }
        }
    }

    private fun Apply(Core: Engine, Slot: Stroke) {
        if (World.Key == 0 || World.Key == Slot.AppliedKey) {
            return
        }
        Slot.AppliedKey = World.Key
        val Space = Core.Workspace
        Space.Find("AndRoveMap")?.Destroy()
        val Folder = Space.Add("Folder", "Name" to "AndRoveMap")
        val Thick = 16f
        for (Row in World.Parts) {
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
                "Material" to if (Liquid) "Water" else "Plastic",
                "Transparency" to if (See || Liquid) 0.55 else 0.0,
            )
        }
    }

    private fun Place(Core: Engine) {
        val Here = World.Body ?: return
        val Root = RootOf(Core) ?: return
        Root["CFrame"] = CFrame(Vector3(Here.X, Here.Y, Here.Z))
    }

    private fun Quiet(Core: Engine, Slot: Stroke) {
        if (Slot.BodyQuiet) {
            return
        }
        val Character = Core.LocalPlayer?.get("Character") as? Node ?: return
        for (Child in Character.Children) {
            if (Child.IsA("BasePart")) {
                Child["CanCollide"] = false
                Child["CanQuery"] = false
            }
        }
        Slot.BodyQuiet = true
    }

    private fun Steer(Core: Engine, Id: String, Slot: Stroke) {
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
        val SameStick = abs(StickX - Slot.SentX) < 0.08f && abs(StickZ - Slot.SentZ) < 0.08f
        val SameYaw = abs(Yaw - Slot.SentYaw) < 0.12f
        val Rising = Leap && !Slot.SentLeap
        if (!Rising && SameStick && SameYaw) {
            Slot.SentLeap = Leap
            return
        }
        if (!Rising && Now - Slot.LastStick < 90_000_000L) {
            return
        }
        Slot.LastStick = Now
        Slot.SentX = StickX
        Slot.SentZ = StickZ
        Slot.SentYaw = Yaw
        Slot.SentLeap = Leap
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
        SessionRegistry.ExecuteQuiet(Id, Source)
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
