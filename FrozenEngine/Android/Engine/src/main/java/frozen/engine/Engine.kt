package frozen.engine

internal object Native { // Функции из библиотеки на C++
    init { System.loadLibrary("FrozenEngine") }
    @JvmStatic external fun Create(Host: Any, Mode: Int, Headless: Boolean): Long
    @JvmStatic external fun Destroy(P: Long)
    @JvmStatic external fun Step(P: Long, Elapsed: Float)
    @JvmStatic external fun SetHeadless(P: Long, On: Boolean)
    @JvmStatic external fun IsHeadless(P: Long): Boolean
    @JvmStatic external fun Advance(P: Long, Seconds: Float)
    @JvmStatic external fun Draw(P: Long, Width: Int, Height: Int, Elapsed: Float): Boolean
    @JvmStatic external fun ContextLost(P: Long)
    @JvmStatic external fun Quality(P: Long, Scale: Float, Budget: Float, Shadows: Boolean, Distance: Float)
    @JvmStatic external fun InterfaceScale(P: Long, Scale: Float)
    @JvmStatic external fun New(P: Long, Class: String, Parent: Int): Int
    @JvmStatic external fun Service(P: Long, Name: String): Int
    @JvmStatic external fun Player(P: Long): Int
    @JvmStatic external fun Find(P: Long, Id: Int, Name: ByteArray, Deep: Boolean): Int
    @JvmStatic external fun Children(P: Long, Id: Int): IntArray
    @JvmStatic external fun ClassOf(P: Long, Id: Int): String?
    @JvmStatic external fun IsA(P: Long, Id: Int, Class: String): Boolean
    @JvmStatic external fun Write(P: Long, Id: Int, Name: String, Value: ByteArray): Boolean
    @JvmStatic external fun Read(P: Long, Id: Int, Name: String): ByteArray
    @JvmStatic external fun Clone(P: Long, Id: Int): Int
    @JvmStatic external fun Remove(P: Long, Id: Int)
    @JvmStatic external fun Listen(P: Long, Id: Int, Event: String, Call: Int): Boolean
    @JvmStatic external fun Fire(P: Long, Id: Int, Player: Int, ToServer: Boolean, Args: ByteArray): Boolean
    @JvmStatic external fun FillBall(P: Long, X: Float, Y: Float, Z: Float, Radius: Float, Material: Int)
    @JvmStatic external fun FillBlock(P: Long, Place: FloatArray, X: Float, Y: Float, Z: Float, Material: Int)
    @JvmStatic external fun WriteTerrain(P: Long, X: Int, Y: Int, Z: Int, SizeX: Int, SizeY: Int, SizeZ: Int, Kinds: ByteArray, Shares: FloatArray?)
    @JvmStatic external fun Explode(P: Long, X: Float, Y: Float, Z: Float, Radius: Float, Force: Float, Dig: Boolean)
    @JvmStatic external fun RayCast(P: Long, X: Float, Y: Float, Z: Float, Wx: Float, Wy: Float, Wz: Float): FloatArray?
    @JvmStatic external fun Provide(P: Long, Name: String, Data: ByteArray): Boolean
    @JvmStatic external fun Touch(P: Long, Id: Int, Phase: Int, X: Float, Y: Float): Boolean
    @JvmStatic external fun Key(P: Long, Name: String, Down: Boolean)
    @JvmStatic external fun Type(P: Long, Text: ByteArray, Whole: Boolean)
    @JvmStatic external fun Controls(P: Long, On: Boolean, Show: Boolean)
    @JvmStatic external fun Receive(P: Long, Peer: Int, Data: ByteArray)
    @JvmStatic external fun Connect(P: Long, Name: ByteArray, UserId: Double, Pass: ByteArray)
    @JvmStatic external fun Disconnect(P: Long, Peer: Int)
    @JvmStatic external fun ListenUdp(P: Long, Port: Int): Boolean
    @JvmStatic external fun DialUdp(P: Long, Host: String, Port: Int, Name: ByteArray, UserId: Double, Pass: ByteArray): Boolean
    @JvmStatic external fun Join(P: Long, UserId: Double, Name: ByteArray): Int
    @JvmStatic external fun Run(P: Long, Source: ByteArray, Name: String): Boolean
    @JvmStatic external fun Bind(P: Long, LuaState: Long)
    @JvmStatic external fun Save(P: Long): ByteArray
    @JvmStatic external fun Load(P: Long, Data: ByteArray): Boolean
    @JvmStatic external fun Report(P: Long): FloatArray
}

enum class Mode { Offline, Server, Client } // Одиночная игра, сервер, клиент

/** Узел дерева объектов: Part, Model, TextButton и любой другой класс. Свойства - через квадратные скобки: Node["Color"] = Color3(1f, 0f, 0f) */
class Node internal constructor(val Host: Engine, internal val Id: Int) {
    operator fun get(Name: String): Any? = Codec.Decode(Native.Read(Host.P, Id, Name), Host).firstOrNull()
    operator fun set(Name: String, Value: Any?) { Native.Write(Host.P, Id, Name, Codec.Encode(listOf(Value))) }
    fun Put(vararg All: Pair<String, Any?>): Node { for ((K, V) in All) this[K] = V; return this } // Сразу несколько свойств
    val ClassName: String? get() = Native.ClassOf(Host.P, Id) // null - объект уничтожен
    var Name: String get() = this["Name"] as? String ?: ""; set(V) { this["Name"] = V }
    var Parent: Node? get() = this["Parent"] as? Node; set(V) { this["Parent"] = V }
    val Children: List<Node> get() = Native.Children(Host.P, Id).map { Node(Host, it) }
    fun IsA(Class: String) = Native.IsA(Host.P, Id, Class)
    fun Find(Name: String, Deep: Boolean = false): Node? = Host.Wrap(Native.Find(Host.P, Id, Name.toByteArray(), Deep))
    fun Add(Class: String, vararg All: Pair<String, Any?>): Node = Host.Create(Class).also { it.Put(*All); it.Parent = this } // Создать потомка
    fun Clone(): Node? = Host.Wrap(Native.Clone(Host.P, Id))
    fun Destroy() = Native.Remove(Host.P, Id)
    fun On(Event: String, Do: (List<Any?>) -> Unit): Boolean { Host.Calls.add(Do); return Native.Listen(Host.P, Id, Event, Host.Calls.size - 1) } // "Touched", "Activated", "Changed:Position"...
    fun FireServer(vararg Args: Any?) = Native.Fire(Host.P, Id, 0, true, Codec.Encode(Args.toList()))
    fun FireClient(Player: Node?, vararg Args: Any?) = Native.Fire(Host.P, Id, Player?.Id ?: 0, false, Codec.Encode(Args.toList())) // null - всем
    override fun equals(other: Any?) = other is Node && other.Id == Id && other.Host === Host
    override fun hashCode() = Id
    override fun toString() = "$ClassName($Name)"
}

data class Report(val PhysicsMs: Float, val ScriptsMs: Float, val NetworkMs: Float, val TerrainMs: Float, val RenderMs: Float, val StepMs: Float, val WorldBytes: Long, val TerrainBytes: Long, val SurfaceBytes: Long, val ObjectBytes: Long, val ScriptBytes: Long, val NetworkBytes: Long, val ContentBytes: Long, val RenderBytes: Long, val VideoBytes: Long, val Parts: Int, val Awake: Int, val Objects: Int, val Draws: Int, val Triangles: Int, val PartsShown: Int)

/** Движок. Все вызовы - из одного потока: у FrozenView это поток рисования, туда попадают через FrozenView.Post */
class Engine(val Mode: Mode = frozen.engine.Mode.Offline, StartHeadless: Boolean = Mode == frozen.engine.Mode.Server) : AutoCloseable {
    internal val Calls = ArrayList<(List<Any?>) -> Unit>()
    var OnRequest: (String) -> Unit = {}                          // Нужен файл: картинка или модель. Ответить - Provide, можно позже
    var OnPrint: (String, Int) -> Unit = { T, L -> println(if (L == 2) "Ошибка: $T" else T) }
    var OnKeyboard: (Boolean, String) -> Unit = { _, _ -> }
    var OnSend: (Int, ByteArray) -> Unit = { _, _ -> }            // Отправить пакет своим транспортом
    var OnAccept: (Int, String, Double, String) -> Boolean = { _, _, _, _ -> true }
    var OnJoined: (Boolean, String) -> Unit = { _, _ -> }
    internal var P = Native.Create(this, Mode.ordinal, StartHeadless)

    /** Без картинки: физика, столкновения, скрипты и сеть работают, а рисование, тени, свет и интерфейс - нет */
    var Headless: Boolean get() = Native.IsHeadless(P); set(V) = Native.SetHeadless(P, V)
    fun Advance(Seconds: Float) = Native.Advance(P, Seconds) // Просчитать столько времени мира сразу

    val Workspace: Node get() = Service("Workspace")!!
    val LocalPlayer: Node? get() = Wrap(Native.Player(P))
    fun Service(Name: String): Node? = Wrap(Native.Service(P, Name))
    fun Create(Class: String, Parent: Node? = null): Node = Wrap(Native.New(P, Class, Parent?.Id ?: 0)) ?: throw IllegalArgumentException("Нет класса $Class")
    fun Step(Elapsed: Float) = Native.Step(P, Elapsed)
    fun Draw(Width: Int, Height: Int, Elapsed: Float): Boolean = Native.Draw(P, Width, Height, Elapsed)
    fun ContextLost() = Native.ContextLost(P)
    fun Quality(Scale: Float = 1f, FrameBudget: Float = 0f, Shadows: Boolean = true, Distance: Float = 3000f) = Native.Quality(P, Scale, FrameBudget, Shadows, Distance)
    fun InterfaceScale(PixelsPerUnit: Float) = Native.InterfaceScale(P, PixelsPerUnit)

    fun FillBall(Center: Vector3, Radius: Float, What: Material) = Native.FillBall(P, Center.X, Center.Y, Center.Z, Radius, What.ordinal)
    fun FillBlock(Place: CFrame, Size: Vector3, What: Material) = Native.FillBlock(P, floatArrayOf(Place.Position.X, Place.Position.Y, Place.Position.Z, Place.Qx, Place.Qy, Place.Qz, Place.Qw), Size.X, Size.Y, Size.Z, What.ordinal)
    fun WriteTerrain(X: Int, Y: Int, Z: Int, SizeX: Int, SizeY: Int, SizeZ: Int, Kinds: ByteArray, Shares: FloatArray? = null) = Native.WriteTerrain(P, X, Y, Z, SizeX, SizeY, SizeZ, Kinds, Shares) // Клетки 4x4x4: X быстрее всех, потом Y, потом Z
    fun Explode(At: Vector3, Radius: Float, Force: Float = 60f, Dig: Boolean = true) = Native.Explode(P, At.X, At.Y, At.Z, Radius, Force, Dig)
    fun RayCast(From: Vector3, Way: Vector3): RayHit? = Native.RayCast(P, From.X, From.Y, From.Z, Way.X, Way.Y, Way.Z)?.let { RayHit(Wrap(it[0].toInt()), Vector3(it[1], it[2], it[3]), Vector3(it[4], it[5], it[6]), it[7], Material.entries[it[8].toInt()]) }

    fun Provide(Name: String, Data: ByteArray): Boolean = Native.Provide(P, Name, Data) // PNG, JPEG, WebP, GLB, OBJ
    fun Touch(Id: Int, Phase: Int, X: Float, Y: Float): Boolean = Native.Touch(P, Id, Phase, X, Y)
    fun Key(Name: String, Down: Boolean) = Native.Key(P, Name, Down)
    fun Type(Text: String, Whole: Boolean = false) = Native.Type(P, Text.toByteArray(), Whole)
    fun Controls(On: Boolean, Buttons: Boolean) = Native.Controls(P, On, Buttons)

    fun Receive(Peer: Int, Data: ByteArray) = Native.Receive(P, Peer, Data)
    fun Connect(Name: String, UserId: Double, Pass: String = "") = Native.Connect(P, Name.toByteArray(), UserId, Pass.toByteArray())
    fun Disconnect(Peer: Int) = Native.Disconnect(P, Peer)
    fun Listen(Port: Int): Boolean = Native.ListenUdp(P, Port) // Готовый UDP: сервер
    fun Dial(Host: String, Port: Int, Name: String, UserId: Double, Pass: String = ""): Boolean = Native.DialUdp(P, Host, Port, Name.toByteArray(), UserId, Pass.toByteArray()) // и клиент
    fun Join(UserId: Double, Name: String): Node? = Wrap(Native.Join(P, UserId, Name.toByteArray()))

    fun Run(Source: String, Name: String = "команда"): Boolean = Native.Run(P, Source.toByteArray(), Name)
    fun Bind(LuaState: Long) = Native.Bind(P, LuaState) // Адрес lua_State приложения: API движка появится в его машине
    fun Save(): ByteArray = Native.Save(P)
    fun Load(Map: ByteArray): Boolean = Native.Load(P, Map)
    fun Report(): Report = Native.Report(P).let { Report(it[0], it[1], it[2], it[3], it[4], it[5], it[6].toLong(), it[7].toLong(), it[8].toLong(), it[9].toLong(), it[10].toLong(), it[11].toLong(), it[12].toLong(), it[13].toLong(), it[14].toLong(), it[15].toInt(), it[16].toInt(), it[17].toInt(), it[18].toInt(), it[19].toInt(), it[20].toInt()) }
    override fun close() { if (P != 0L) Native.Destroy(P); P = 0 }

    internal fun Wrap(Id: Int): Node? = if (Id == 0) null else Node(this, Id)
    // Отсюда движок зовёт приложение
    @Suppress("unused") private fun NativeSend(Peer: Int, Data: ByteArray) = OnSend(Peer, Data)
    @Suppress("unused") private fun NativeRequest(Name: ByteArray) = OnRequest(String(Name))
    @Suppress("unused") private fun NativePrint(Text: ByteArray, Level: Int) = OnPrint(String(Text), Level)
    @Suppress("unused") private fun NativeKeyboard(Show: Boolean, Text: ByteArray) = OnKeyboard(Show, String(Text))
    @Suppress("unused") private fun NativeAccept(Peer: Int, Name: ByteArray, UserId: Double, Pass: ByteArray): Boolean = OnAccept(Peer, String(Name), UserId, String(Pass))
    @Suppress("unused") private fun NativeJoined(Ok: Boolean, Why: ByteArray) = OnJoined(Ok, String(Why))
    @Suppress("unused") private fun NativeEvent(Call: Int, Args: ByteArray) { Calls[Call](Codec.Decode(Args, this)) }
}
