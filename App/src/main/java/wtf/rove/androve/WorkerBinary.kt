package wtf.rove.androve

import android.content.Context
import java.io.File

/**
 * The desktop app launches `rove-session-worker` (the terminal binary with
 * `--worker`). On Android that same binary is packaged as `libandroveworker.so`
 * so the package manager extracts it into nativeLibraryDir, which is executable.
 */
object WorkerBinary {
    fun Locate(Context: Context): File {
        val Native = File(Context.applicationInfo.nativeLibraryDir, "libandroveworker.so")
        if (Native.isFile && Native.canExecute()) {
            return Native
        }
        val Bundled = File(Context.applicationInfo.nativeLibraryDir, "librove.so")
        if (Bundled.isFile) {
            return Bundled
        }
        return Native
    }
}
