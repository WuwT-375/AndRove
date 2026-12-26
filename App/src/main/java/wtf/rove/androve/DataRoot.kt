package wtf.rove.androve

import android.content.Context
import android.content.res.AssetManager
import java.io.File

/** Unpacks `vendor/roblox-player-scripts-751` and returns the directory to set as `ROVE_DATA_ROOT`. */
object DataRoot {
    fun Ensure(Context: Context): File? {
        val Root = File(Context.filesDir, "RoveData")
        val Marker = File(Root, "vendor/roblox-player-scripts-751/PlayerScriptsLoader.rbxp")
        if (!Marker.isFile) {
            Root.deleteRecursively()
            CopyTree(Context.assets, "RoveData", Root)
        }
        return if (Marker.isFile) Root else null
    }

    private fun CopyTree(Assets: AssetManager, Path: String, Dest: File) {
        val Kids = Assets.list(Path) ?: emptyArray()
        if (Kids.isEmpty()) {
            Dest.parentFile?.mkdirs()
            try {
                Assets.open(Path).use { Input ->
                    Dest.outputStream().use { Output -> Input.copyTo(Output) }
                }
            } catch (Ignored: Exception) {
            }
            return
        }
        Dest.mkdirs()
        for (Kid in Kids) {
            CopyTree(Assets, "$Path/$Kid", File(Dest, Kid))
        }
    }
}
