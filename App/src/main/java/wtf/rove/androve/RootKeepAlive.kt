package wtf.rove.androve

import android.util.Log
import java.io.File

/**
 * Optional soft keep-alive when the device is rooted.
 * Only writes this process's oom_score_adj and renices the current PID.
 * Never touches other apps, partitions, Magisk modules, or SELinux policy.
 */
object RootKeepAlive {
    @Volatile private var Cached: Boolean? = null
    @Volatile private var Applied: Boolean = false

    fun HasRoot(): Boolean {
        Cached?.let { return it }
        val Found = Detect()
        Cached = Found
        return Found
    }

    fun SoftProtect(): Boolean {
        if (!HasRoot()) {
            return false
        }
        if (Applied) {
            return true
        }
        val Pid = android.os.Process.myPid()
        val ScoreOk = RunSu(listOf("sh", "-c", "echo -1000 > /proc/$Pid/oom_score_adj"))
        val NiceOk = RunSu(listOf("sh", "-c", "renice -n -10 -p $Pid >/dev/null 2>&1 || true"))
        Applied = ScoreOk || NiceOk
        if (Applied) {
            Log.i("AndRove", "root soft keep-alive applied for pid $Pid")
        }
        return Applied
    }

    private fun Detect(): Boolean {
        val Paths = listOf(
            "/system/bin/su",
            "/system/xbin/su",
            "/sbin/su",
            "/data/local/tmp/su",
            "/su/bin/su",
            "/magisk/.core/bin/su",
        )
        if (Paths.any { Path -> File(Path).canExecute() }) {
            return true
        }
        return try {
            val Process = Runtime.getRuntime().exec(arrayOf("which", "su"))
            val Line = Process.inputStream.bufferedReader().readLine()
            Process.waitFor()
            !Line.isNullOrBlank()
        } catch (Ignored: Exception) {
            false
        }
    }

    private fun RunSu(Args: List<String>): Boolean {
        return try {
            val Command = ArrayList<String>()
            Command.add("su")
            Command.add("-c")
            Command.add(Args.joinToString(" ") { Piece ->
                if (Piece.contains(' ')) "\"$Piece\"" else Piece
            })
            // Prefer: su -c 'echo -1000 > /proc/PID/oom_score_adj'
            val Script = when {
                Args.size >= 3 && Args[0] == "sh" && Args[1] == "-c" -> Args[2]
                else -> Args.joinToString(" ")
            }
            val Process = Runtime.getRuntime().exec(arrayOf("su", "-c", Script))
            val Code = Process.waitFor()
            Code == 0
        } catch (Error: Exception) {
            Log.w("AndRove", "root command failed", Error)
            false
        }
    }
}
