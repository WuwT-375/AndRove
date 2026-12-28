package wtf.rove.androve

import android.content.Context
import java.io.File

/** Output of scripts run from the Scripts tab. Not cleared when a profile leaves. */
object ScriptLog {
    fun Read(Context: Context): String {
        val File = File(Context.filesDir, "Logs/scripts.log")
        return if (File.isFile) File.readText() else ""
    }

    fun Append(Context: Context, Text: String) {
        if (Text.isEmpty()) {
            return
        }
        val File = File(Context.filesDir, "Logs/scripts.log")
        File.parentFile?.mkdirs()
        File.appendText(if (Text.endsWith("\n")) Text else Text + "\n")
    }
}
