package wtf.rove.androve

import android.content.Context
import org.json.JSONArray
import org.json.JSONObject
import java.io.File
import java.util.UUID

data class ScriptRecord(
    val Id: String,
    val Name: String,
    val Autoexec: Boolean,
    val Updated: Long,
)

/**
 * Named Luau sources in the app's private files. Autoexec scripts are sent
 * to every client once its worker reports luau_ready. The draft id is the
 * session editor text and is not auto-executed.
 */
object ScriptStore {
    const val DraftId = "draft"

    private lateinit var Root: File
    private lateinit var IndexFile: File

    fun Open(Context: Context) {
        Root = File(Context.filesDir, "Scripts")
        Root.mkdirs()
        IndexFile = File(Root, "Index.json")
        if (!IndexFile.exists()) {
            IndexFile.writeText("[]")
        }
    }

    fun List(): List<ScriptRecord> {
        val Array = JSONArray(IndexFile.readText())
        val Out = ArrayList<ScriptRecord>(Array.length())
        for (Index in 0 until Array.length()) {
            val Object = Array.getJSONObject(Index)
            val Id = Object.optString("id")
            if (Id.isEmpty() || Id == DraftId) {
                continue
            }
            Out.add(
                ScriptRecord(
                    Id = Id,
                    Name = Object.optString("name", "Script"),
                    Autoexec = Object.optBoolean("autoexec", false),
                    Updated = Object.optLong("updated", 0L),
                ),
            )
        }
        return Out
    }

    fun Read(Id: String): String {
        val Body = File(Root, "$Id.luau")
        return if (Body.isFile) Body.readText() else ""
    }

    fun Save(Id: String?, Name: String, Source: String, Autoexec: Boolean): ScriptRecord {
        val FinalId = if (Id.isNullOrBlank()) UUID.randomUUID().toString() else Id
        File(Root, "$FinalId.luau").writeText(Source)
        if (FinalId == DraftId) {
            return ScriptRecord(DraftId, "Draft", false, System.currentTimeMillis())
        }
        val Now = System.currentTimeMillis()
        val Kept = List().filter { Record -> Record.Id != FinalId }
        val Record = ScriptRecord(FinalId, Name.ifBlank { "Script" }, Autoexec, Now)
        Write(listOf(Record) + Kept)
        return Record
    }

    fun SaveByName(Name: String, Source: String, Autoexec: Boolean): ScriptRecord {
        val Existing = List().firstOrNull { Record -> Record.Name == Name }
        return Save(Existing?.Id, Name, Source, Autoexec)
    }

    fun Rename(Id: String, Name: String): String? {
        if (Id == DraftId) {
            return "Load a saved script first"
        }
        val Clean = Name.ifBlank { "Script" }
        if (List().any { Record -> Record.Id != Id && Record.Name == Clean }) {
            return "A script named $Clean already exists"
        }
        val Next = List().map { Record ->
            if (Record.Id == Id) Record.copy(Name = Clean, Updated = System.currentTimeMillis()) else Record
        }
        if (Next.none { Record -> Record.Id == Id }) {
            return "That script is no longer saved"
        }
        Write(Next)
        return null
    }

    fun SetAutoexec(Id: String, On: Boolean) {
        val Next = List().map { Record ->
            if (Record.Id == Id) Record.copy(Autoexec = On, Updated = System.currentTimeMillis()) else Record
        }
        Write(Next)
    }

    fun Delete(Id: String) {
        if (Id == DraftId) {
            return
        }
        File(Root, "$Id.luau").delete()
        Write(List().filter { Record -> Record.Id != Id })
    }

    fun AutoexecSources(): List<ScriptRecord> = List().filter { Record -> Record.Autoexec }

    private fun Write(Records: List<ScriptRecord>) {
        val Array = JSONArray()
        for (Record in Records) {
            Array.put(
                JSONObject()
                    .put("id", Record.Id)
                    .put("name", Record.Name)
                    .put("autoexec", Record.Autoexec)
                    .put("updated", Record.Updated),
            )
        }
        IndexFile.writeText(Array.toString())
    }
}
