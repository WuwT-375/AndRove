package wtf.rove.androve

import android.content.Context
import java.io.File

/** Join log on disk. Nothing here is cleared when the worker exits. */
object SessionLog {
    fun Read(Context: Context, Id: String): String {
        val File = FileFor(Context, Id)
        return if (File.isFile) File.readText() else ""
    }

    fun Append(Context: Context, Id: String, Text: String) {
        if (Text.isEmpty()) {
            return
        }
        val File = FileFor(Context, Id)
        File.parentFile?.mkdirs()
        File.appendText(if (Text.endsWith("\n")) Text else Text + "\n")
    }

    private fun FileFor(Context: Context, Id: String): File {
        val Safe = Id.replace(Regex("[^A-Za-z0-9_-]"), "_")
        return File(Context.filesDir, "Logs/$Safe.log")
    }
}
