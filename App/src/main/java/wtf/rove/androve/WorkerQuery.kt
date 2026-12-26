package wtf.rove.androve

import android.content.Context
import java.io.File

data class SearchHit(
    val PlaceId: Long,
    val Name: String,
    val Playing: String,
    val Creator: String,
)

data class SearchOutcome(
    val Rows: List<SearchHit>,
    val Error: String?,
)

/**
 * Runs the packaged Rove binary for the desktop commands that are not a
 * joined session: public search (`--search`).
 */
object WorkerQuery {
    fun Search(Context: Context, Query: String): SearchOutcome {
        val Binary = WorkerBinary.Locate(Context)
        if (!Binary.isFile) {
            return SearchOutcome(emptyList(), "The Rove client is not in this install (${Binary.absolutePath})")
        }
        val Started = try {
            ProcessBuilder(Binary.absolutePath, "--search", Query)
                .redirectErrorStream(false)
                .start()
        } catch (Error: Exception) {
            return SearchOutcome(emptyList(), Error.message ?: "Could not start search")
        }
        val Output = Started.inputStream.bufferedReader().readText()
        val Errors = Started.errorStream.bufferedReader().readText()
        val Code = Started.waitFor()
        if (Code != 0) {
            val Message = (Errors.ifBlank { Output }).trim().ifBlank { "Search exited $Code" }
            return SearchOutcome(emptyList(), Message)
        }
        val Rows = ArrayList<SearchHit>()
        for (Line in Output.lineSequence()) {
            if (Line.isBlank()) {
                continue
            }
            val Parts = Line.split('\t')
            if (Parts.size < 4) {
                continue
            }
            val Place = Parts[0].toLongOrNull() ?: continue
            val Playing = Parts[2].removeSuffix(" playing").trim()
            Rows.add(SearchHit(Place, Parts[1], Playing, Parts[3]))
        }
        return SearchOutcome(Rows, null)
    }

    fun SavesDir(Context: Context, AccountId: String): File {
        val Root = Context.getExternalFilesDir(null) ?: Context.filesDir
        val Dir = File(Root, "Saves/$AccountId")
        Dir.mkdirs()
        return Dir
    }
}
