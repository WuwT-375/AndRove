package wtf.rove.androve

import android.content.ClipData
import android.content.ClipboardManager
import android.os.Bundle
import android.widget.ArrayAdapter
import android.widget.Button
import android.widget.CheckBox
import android.widget.EditText
import android.widget.ListView
import android.widget.Toast
import androidx.appcompat.app.AlertDialog
import androidx.appcompat.app.AppCompatActivity

class ActivityScripts : AppCompatActivity() {
    override fun attachBaseContext(NewBase: android.content.Context) {
        super.attachBaseContext(Lang.ApplyLocale(NewBase))
    }

    private var OpenId: String? = null
    private var Watching = false
    private var Shown = ""
    private val ProfileIds = ArrayList<String>()

    override fun onCreate(Saved: Bundle?) {
        super.onCreate(Saved)
        setContentView(R.layout.activity_scripts)
        Tabs.Bind(this)
        val Field = findViewById<EditText>(R.id.ScriptField)
        val Draft = ScriptStore.Read(ScriptStore.DraftId)
        Field.setText(if (Draft.isNotEmpty()) Draft else "print(game.PlaceId)\n")
        findViewById<Button>(R.id.SaveScript).setOnClickListener { Save() }
        findViewById<Button>(R.id.RenameScript).setOnClickListener { Rename() }
        findViewById<Button>(R.id.DeleteScript).setOnClickListener { Delete() }
        findViewById<Button>(R.id.RunScript).setOnClickListener { Run() }
        findViewById<Button>(R.id.CopyScriptLog).setOnClickListener {
            val Text = ScriptLog.Read(this)
            getSystemService(ClipboardManager::class.java).setPrimaryClip(ClipData.newPlainText("AndRove", Text))
            Toast.makeText(this, "Script log copied (${Text.length} chars)", Toast.LENGTH_SHORT).show()
        }
        findViewById<ListView>(R.id.ScriptList).setOnItemClickListener { _, _, Index, _ ->
            val Rows = ScriptStore.List()
            if (Index !in Rows.indices) {
                return@setOnItemClickListener
            }
            val Record = Rows[Index]
            OpenId = Record.Id
            findViewById<EditText>(R.id.ScriptName).setText(Record.Name)
            findViewById<CheckBox>(R.id.AutoexecBox).isChecked = Record.Autoexec
            Field.setText(ScriptStore.Read(Record.Id))
        }
    }

    override fun onStart() {
        super.onStart()
        Watching = true
        FillScripts()
        FillProfiles()
        ShowLog()
        Thread({
            while (Watching) {
                try {
                    Thread.sleep(600)
                } catch (Ignored: InterruptedException) {
                    break
                }
                if (!Watching) {
                    break
                }
                runOnUiThread {
                    if (Watching) {
                        ShowLog()
                    }
                }
            }
        }, "AndRoveScriptLog").start()
    }

    override fun onStop() {
        Watching = false
        val Source = findViewById<EditText>(R.id.ScriptField).text?.toString().orEmpty()
        ScriptStore.Save(ScriptStore.DraftId, "Draft", Source, false)
        super.onStop()
    }

    private fun Save() {
        val Name = Name()
        val Source = findViewById<EditText>(R.id.ScriptField).text.toString()
        val Autoexec = findViewById<CheckBox>(R.id.AutoexecBox).isChecked
        val Saved = ScriptStore.SaveByName(Name, Source, Autoexec)
        OpenId = Saved.Id
        FillScripts()
        Toast.makeText(this, "Saved $Name", Toast.LENGTH_SHORT).show()
    }

    private fun Rename() {
        val Id = OpenId
        if (Id == null) {
            Toast.makeText(this, "Load a saved script first", Toast.LENGTH_SHORT).show()
            return
        }
        val Error = ScriptStore.Rename(Id, Name())
        if (Error != null) {
            Toast.makeText(this, Error, Toast.LENGTH_SHORT).show()
            return
        }
        FillScripts()
        Toast.makeText(this, "Renamed", Toast.LENGTH_SHORT).show()
    }

    private fun Delete() {
        val Id = OpenId
        if (Id == null) {
            Toast.makeText(this, "Load a saved script first", Toast.LENGTH_SHORT).show()
            return
        }
        val Name = ScriptStore.List().firstOrNull { Record -> Record.Id == Id }?.Name ?: "this script"
        AlertDialog.Builder(this)
            .setTitle("Delete script")
            .setMessage("Delete $Name? This cannot be undone.")
            .setNegativeButton("Cancel", null)
            .setPositiveButton("Delete") { _, _ ->
                ScriptStore.Delete(Id)
                OpenId = null
                FillScripts()
            }
            .show()
    }

    private fun Run() {
        val Source = findViewById<EditText>(R.id.ScriptField).text.toString()
        ScriptStore.Save(ScriptStore.DraftId, "Draft", Source, false)
        val Ids = Targets()
        if (Ids.isEmpty()) {
            val Why = if (findViewById<CheckBox>(R.id.AllRunning).isChecked) {
                "No profile is in a game"
            } else {
                "Pick profiles, or run on every joined profile"
            }
            Toast.makeText(this, Why, Toast.LENGTH_LONG).show()
            ScriptLog.Append(this, Why)
            ShowLog()
            return
        }
        for (Id in Ids) {
            val Label = SessionRegistry.Current(Id)?.Label ?: AccountVault.Get(Id)?.Label ?: Id
            val Result = SessionRegistry.SubmitScript(Id, Source)
            ScriptLog.Append(this, "$Label: $Result (${Source.length} bytes)")
        }
        ShowLog()
    }

    private fun Targets(): List<String> {
        if (findViewById<CheckBox>(R.id.AllRunning).isChecked) {
            return SessionRegistry.Running().map { Live -> Live.Secret.Record.Id }
        }
        val List = findViewById<ListView>(R.id.ProfilePick)
        val Chosen = ArrayList<String>()
        for (Index in ProfileIds.indices) {
            if (List.isItemChecked(Index)) {
                Chosen.add(ProfileIds[Index])
            }
        }
        return Chosen
    }

    private fun Name(): String {
        return findViewById<EditText>(R.id.ScriptName).text.toString().trim().ifBlank { "Script" }
    }

    private fun FillScripts() {
        val Rows = ScriptStore.List()
        val Labels = Rows.map { Record ->
            val Mark = if (Record.Autoexec) "autoexec" else "manual"
            "${Record.Name} · $Mark"
        }
        findViewById<ListView>(R.id.ScriptList).adapter = ArrayAdapter(this, R.layout.account_row, Labels)
    }

    private fun FillProfiles() {
        val Profiles = AccountVault.List()
        ProfileIds.clear()
        val Lines = Profiles.map { Record ->
            ProfileIds.add(Record.Id)
            val Live = if (SessionRegistry.Current(Record.Id) == null) "idle" else "in game"
            "${Record.Label} · $Live"
        }
        findViewById<ListView>(R.id.ProfilePick).adapter = ArrayAdapter(
            this,
            android.R.layout.simple_list_item_multiple_choice,
            Lines,
        )
    }

    private fun ShowLog() {
        val Text = ScriptLog.Read(this)
        if (Text == Shown) {
            return
        }
        Shown = Text
        findViewById<android.widget.TextView>(R.id.ScriptLogView).text = Text
    }
}
