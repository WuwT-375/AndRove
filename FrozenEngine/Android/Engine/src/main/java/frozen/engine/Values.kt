package frozen.engine

import java.io.ByteArrayOutputStream
import java.nio.ByteBuffer
import java.nio.ByteOrder

// Типы движка. Дробные числа, строки, логические значения и списки передаются обычными типами Kotlin
data class Vector3(val X: Float = 0f, val Y: Float = 0f, val Z: Float = 0f) {
    operator fun plus(B: Vector3) = Vector3(X + B.X, Y + B.Y, Z + B.Z)
    operator fun minus(B: Vector3) = Vector3(X - B.X, Y - B.Y, Z - B.Z)
    operator fun times(S: Float) = Vector3(X * S, Y * S, Z * S)
}
data class Color3(val R: Float = 1f, val G: Float = 1f, val B: Float = 1f) { companion object { fun Rgb(R: Int, G: Int, B: Int) = Color3(R / 255f, G / 255f, B / 255f) } }
data class Vector2(val X: Float = 0f, val Y: Float = 0f)
data class CFrame(val Position: Vector3 = Vector3(), val Qx: Float = 0f, val Qy: Float = 0f, val Qz: Float = 0f, val Qw: Float = 1f)
data class UDim(val Scale: Float = 0f, val Offset: Float = 0f)
data class UDim2(val X: UDim = UDim(), val Y: UDim = UDim()) { constructor(Xs: Float, Xo: Float, Ys: Float, Yo: Float) : this(UDim(Xs, Xo), UDim(Ys, Yo)) }
data class Choice(val Type: Int, val Index: Int) // Пункт перечисления. Записывать удобнее строкой: Part["Material"] = "Grass"
data class Table(val List: List<Any?> = emptyList(), val Fields: Map<String, Any?> = emptyMap())
data class RayHit(val What: Node?, val Position: Vector3, val Normal: Vector3, val Distance: Float, val Material: Material)
enum class Material { Air, Water, Grass, LeafyGrass, Ground, Mud, Sand, Sandstone, Rock, Slate, Limestone, Basalt, CrackedLava, Snow, Ice, Glacier, Salt, Pavement, Asphalt, Concrete, Cobblestone, Brick, WoodPlanks, Plastic, SmoothPlastic, Wood, Metal, DiamondPlate, Foil, Marble, Granite, Fabric, Glass, Neon, ForceField }

internal object Codec { // Тот же формат, что у движка в сети: вид значения и данные, младший байт первым
    fun Encode(Values: List<Any?>): ByteArray {
        val Out = ByteArrayOutputStream(); val Buf = ByteBuffer.allocate(8).order(ByteOrder.LITTLE_ENDIAN)
        fun Var(Value: Int) { var V = Value; while (V and 127.inv() != 0) { Out.write(V and 127 or 128); V = V ushr 7 }; Out.write(V) }
        fun Reals(vararg F: Float) { for (V in F) { Buf.clear(); Buf.putFloat(V); Out.write(Buf.array(), 0, 4) } }
        fun Text(S: String) { val B = S.toByteArray(); Var(B.size); Out.write(B, 0, B.size) }
        fun Put(V: Any?) { when (V) {
            null -> Out.write(0); is Boolean -> { Out.write(1); Out.write(if (V) 1 else 0) }
            is Number -> { Out.write(2); Buf.clear(); Buf.putDouble(V.toDouble()); Out.write(Buf.array(), 0, 8) }
            is String -> { Out.write(3); Text(V) } is Material -> { Out.write(3); Text(V.name) }
            is Vector3 -> { Out.write(4); Reals(V.X, V.Y, V.Z) } is Color3 -> { Out.write(5); Reals(V.R, V.G, V.B) } is Vector2 -> { Out.write(6); Reals(V.X, V.Y) }
            is CFrame -> { Out.write(7); Reals(V.Position.X, V.Position.Y, V.Position.Z, V.Qx, V.Qy, V.Qz, V.Qw) }
            is UDim -> { Out.write(8); Reals(V.Scale, V.Offset) } is UDim2 -> { Out.write(9); Reals(V.X.Scale, V.X.Offset, V.Y.Scale, V.Y.Offset) }
            is Choice -> { Out.write(10); Buf.clear(); Buf.putShort(V.Type.toShort()); Buf.putShort(0); Buf.putInt(V.Index); Out.write(Buf.array(), 0, 8) }
            is Node -> { Out.write(11); Var(V.Id) }
            is Table -> { Out.write(12); Var(V.List.size); V.List.forEach { Put(it) }; Var(V.Fields.size); V.Fields.forEach { (K, X) -> Text(K); Put(X) } }
            is List<*> -> Put(Table(V)); is Map<*, *> -> Put(Table(Fields = V.entries.associate { it.key.toString() to it.value }))
            else -> throw IllegalArgumentException("Движок не знает тип ${V::class.simpleName}")
        } }
        Var(Values.size); Values.forEach { Put(it) }; return Out.toByteArray()
    }
    fun Decode(Data: ByteArray, Host: Engine): List<Any?> {
        val B = ByteBuffer.wrap(Data).order(ByteOrder.LITTLE_ENDIAN)
        fun Var(): Int { var V = 0; var S = 0; while (true) { val X = B.get().toInt(); V = V or ((X and 127) shl S); if (X >= 0) return V; S += 7 } }
        fun Text(): String { val T = ByteArray(Var()); B.get(T); return String(T) }
        fun F() = B.getFloat()
        fun Get(): Any? = when (B.get().toInt()) {
            1 -> B.get().toInt() != 0; 2 -> B.getDouble(); 3 -> Text(); 4 -> Vector3(F(), F(), F()); 5 -> Color3(F(), F(), F()); 6 -> Vector2(F(), F()); 7 -> CFrame(Vector3(F(), F(), F()), F(), F(), F(), F()); 8 -> UDim(F(), F()); 9 -> UDim2(F(), F(), F(), F())
            10 -> { val T = B.getShort().toInt(); B.getShort(); Choice(T, B.getInt()) } 11 -> Var().let { if (it == 0) null else Node(Host, it) }
            12 -> { val L = List(Var()) { Get() }; Table(L, List(Var()) { Text() to Get() }.toMap()) } else -> null
        }
        return List(Var()) { Get() }
    }
}
