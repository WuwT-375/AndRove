package wtf.rove.androve

import android.content.ClipData
import android.content.ClipboardManager
import android.content.Intent
import android.os.Bundle
import android.widget.Button
import android.widget.CheckBox
import android.widget.EditText
import android.widget.TextView
import android.widget.Toast
import androidx.appcompat.app.AppCompatActivity
import org.json.JSONArray
import org.json.JSONObject
import java.util.concurrent.atomic.AtomicLong

class ActivitySession : AppCompatActivity() {
    override fun attachBaseContext(NewBase: android.content.Context) {
        super.attachBaseContext(Lang.ApplyLocale(NewBase))
    }

    private var AccountId: String = ""
    private var Watching = false
    private var Lease: String? = null
    private val Sequence = AtomicLong(1)
    private var AttachId = -1L
    private var AfterAttach: (() -> Unit)? = null
    private val Listener: (JSONObject) -> Unit = { Frame ->
        runOnUiThread { OnFrame(Frame) }
    }

    override fun onCreate(Saved: Bundle?) {
        super.onCreate(Saved)
        setContentView(R.layout.activity_session)
        Tabs.Bind(this)
        AccountId = intent.getStringExtra(ExtraId).orEmpty()
        val Record = AccountVault.Get(AccountId)
        findViewById<TextView>(R.id.SessionTitle).text = Record?.Label ?: "Session"
        val PlaceExtra = intent.getLongExtra(ExtraPlace, 0L)
        val PlaceField = findViewById<EditText>(R.id.PlaceField)
        if (PlaceExtra > 0L) {
            PlaceField.setText(PlaceExtra.toString())
        } else if (AppPrefs.HomePlaceId(this) > 0L) {
            PlaceField.setText(AppPrefs.HomePlaceId(this).toString())
        } else if (Record != null && Record.LastPlaceId > 0L) {
            PlaceField.setText(Record.LastPlaceId.toString())
        }
        if (Record != null) {
            if (Record.LastJobId.isNotEmpty()) {
                findViewById<EditText>(R.id.JobField).setText(Record.LastJobId)
            }
            if (Record.LastPrivate.isNotEmpty()) {
                findViewById<EditText>(R.id.PrivateField).setText(Record.LastPrivate)
            }
            findViewById<EditText>(R.id.SecondsField).setText(Record.LastSeconds.toString())
            findViewById<CheckBox>(R.id.AutoRejoinBox).isChecked = Record.AutoRejoin
        }
        findViewById<Button>(R.id.JoinButton).setOnClickListener { Join() }
        findViewById<Button>(R.id.LeaveButton).setOnClickListener {
            Watching = false
            SessionRegistry.Leave(this, AccountId)
            Append("left")
        }
        findViewById<Button>(R.id.SearchButton).setOnClickListener {
            startActivity(Intent(this, ActivitySearch::class.java).putExtra(ActivitySearch.ExtraId, AccountId))
        }
        findViewById<Button>(R.id.SendChat).setOnClickListener { SendChat() }
        findViewById<Button>(R.id.MoveForward).setOnClickListener { Move(0.0, -1.0) }
        findViewById<Button>(R.id.MoveBack).setOnClickListener { Move(0.0, 1.0) }
        findViewById<Button>(R.id.MoveLeft).setOnClickListener { Move(-1.0, 0.0) }
        findViewById<Button>(R.id.MoveRight).setOnClickListener { Move(1.0, 0.0) }
        findViewById<Button>(R.id.JumpButton).setOnClickListener { SimpleLive("input.jump", JSONObject()) }
        findViewById<Button>(R.id.StopMove).setOnClickListener {
            MoveRelease()
            SimpleLive("input.stop", JSONObject())
        }
        findViewById<Button>(R.id.WalkButton).setOnClickListener { Walk() }
        findViewById<Button>(R.id.CopyLog).setOnClickListener {
            val Text = SessionLog.Read(this, AccountId)
            val Clipboard = getSystemService(ClipboardManager::class.java)
            Clipboard.setPrimaryClip(ClipData.newPlainText("AndRove", Text))
            Toast.makeText(this, "Log copied (${Text.length} chars)", Toast.LENGTH_SHORT).show()
        }
    }

    override fun onStart() {
        super.onStart()
        Watching = true
        SessionRegistry.Watch(AccountId, Listener)
        ShowStored()
        Thread({
            while (Watching) {
                try {
                    Thread.sleep(800)
                } catch (Ignored: InterruptedException) {
                    break
                }
                if (!Watching) {
                    break
                }
                val Running = SessionRegistry.Current(AccountId)?.Process
                val Held = Lease
                if (Running != null && Held != null) {
                    Running.Live(
                        "input.heartbeat",
                        JSONObject().put("client", ClientId()).put("lease", Held).put("sequence", Sequence.getAndIncrement()),
                    )
                }
            }
        }, "AndRovePoll").start()
    }

    override fun onStop() {
        Watching = false
        SessionRegistry.Unwatch(AccountId, Listener)
        super.onStop()
    }

    private fun ClientId(): String {
        val Raw = "AndRove" + AccountId.replace("-", "")
        return if (Raw.length >= 32) Raw.take(64) else Raw.padEnd(32, '0')
    }

    private fun Join() {
        val Secret = AccountVault.LoadSecret(AccountId)
        if (Secret == null) {
            Toast.makeText(this, "Account is gone", Toast.LENGTH_SHORT).show()
            return
        }
        val JoinOnly = findViewById<CheckBox>(R.id.JoinOnlyBox).isChecked
        val SaveGame = findViewById<CheckBox>(R.id.SaveGameBox).isChecked
        val Purchases = findViewById<EditText>(R.id.PurchasesField).text.toString().trim()
        if (JoinOnly && (SaveGame || Purchases.isNotEmpty())) {
            Toast.makeText(this, "Join-only keeps no world, so it cannot save a place or buy", Toast.LENGTH_LONG).show()
            return
        }
        if (Purchases.isNotEmpty()) {
            val Parsed = try {
                JSONObject(Purchases)
            } catch (Error: Exception) {
                null
            }
            if (Parsed == null) {
                Toast.makeText(this, "Purchase policy must be a JSON object", Toast.LENGTH_LONG).show()
                return
            }
        }
        val FpsText = findViewById<EditText>(R.id.AfkFpsField).text.toString().trim()
        val Fps = if (FpsText.isEmpty()) {
            null
        } else {
            val Value = FpsText.toIntOrNull()
            if (Value == null || Value !in 2..30) {
                Toast.makeText(this, "AFK frame rate must be 2..30", Toast.LENGTH_LONG).show()
                return
            }
            Value
        }
        val Seconds = findViewById<EditText>(R.id.SecondsField).text.toString().toIntOrNull() ?: 3600
        if (Seconds !in 1..2592000) {
            Toast.makeText(this, "Session length must be 1..2592000 seconds", Toast.LENGTH_LONG).show()
            return
        }
        val SaveDir = if (SaveGame) WorkerQuery.SavesDir(this, AccountId).absolutePath else ""
        Lease = null
        Sequence.set(1)
        val Options = LaunchOptions(
            PlaceId = findViewById<EditText>(R.id.PlaceField).text.toString().toLongOrNull() ?: 0L,
            JobId = findViewById<EditText>(R.id.JobField).text.toString().trim(),
            PrivateLink = findViewById<EditText>(R.id.PrivateField).text.toString().trim(),
            Sandbox = findViewById<CheckBox>(R.id.SandboxBox).isChecked,
            Seconds = Seconds,
            LuaMemoryMib = Secret.Record.LuaMemoryMib,
            Physics = Secret.Record.Physics,
            Lightweight = Secret.Record.Lightweight,
            Afk = findViewById<CheckBox>(R.id.AfkBox).isChecked || Fps != null,
            AfkFps = Fps,
            JoinOnly = JoinOnly,
            SaveGameDir = SaveDir,
            PurchasesJson = Purchases,
            ProxyCheckOnly = false,
            AutoRejoin = findViewById<CheckBox>(R.id.AutoRejoinBox).isChecked && !JoinOnly && !findViewById<CheckBox>(R.id.SandboxBox).isChecked,
        )
        AccountVault.RememberLaunch(AccountId, Options.PlaceId, Options.JobId, Options.PrivateLink, Options.Seconds, Options.AutoRejoin)
        SessionRegistry.Unwatch(AccountId, Listener)
        val Opened = try {
            SessionRegistry.Open(this, Secret, Options)
        } catch (Error: IllegalStateException) {
            Toast.makeText(this, Error.message ?: "No proxy capacity", Toast.LENGTH_LONG).show()
            finish()
            return
        }
        SessionRegistry.Watch(AccountId, Listener)
        Opened.Listeners.add(Listener)
        if (SaveDir.isNotEmpty()) {
            synchronized(Opened.Log) {
                Opened.Log.append("saving into $SaveDir\n")
            }
        }
        ShowStored()
    }

    private fun SendChat() {
        val Text = findViewById<EditText>(R.id.ChatField).text.toString()
        if (Text.isBlank()) {
            return
        }
        SimpleLive("chat.send", JSONObject().put("text", Text).put("typed", true))
        findViewById<EditText>(R.id.ChatField).setText("")
    }

    private fun Walk() {
        val Text = findViewById<EditText>(R.id.WalkField).text.toString().trim()
        if (Text.isEmpty()) {
            return
        }
        val Parts = Text.split(',').map { Piece -> Piece.trim() }
        val Args = if (Parts.size == 3 && Parts.all { Piece -> Piece.toDoubleOrNull() != null }) {
            JSONObject().put(
                "position",
                JSONArray().put(Parts[0].toDouble()).put(Parts[1].toDouble()).put(Parts[2].toDouble()),
            )
        } else {
            JSONObject().put("player", Text)
        }
        SimpleLive("input.walk_to", Args)
    }

    private fun SimpleLive(Action: String, Args: JSONObject) {
        val Running = SessionRegistry.Current(AccountId)?.Process
        if (Running == null) {
            Toast.makeText(this, "Join first", Toast.LENGTH_SHORT).show()
            return
        }
        Running.Live(Action, Args)
    }

    private fun Move(X: Double, Z: Double) {
        val Running = SessionRegistry.Current(AccountId)?.Process
        if (Running == null) {
            Toast.makeText(this, "Join first", Toast.LENGTH_SHORT).show()
            return
        }
        val Held = Lease
        if (Held == null) {
            AfterAttach = { Move(X, Z) }
            AttachId = Running.Live("input.attach", JSONObject().put("client", ClientId()).put("steal", true))
            return
        }
        Running.Live(
            "input.move",
            JSONObject()
                .put("client", ClientId())
                .put("lease", Held)
                .put("sequence", Sequence.getAndIncrement())
                .put("direction", JSONArray().put(X).put(Z)),
        )
    }

    private fun MoveRelease() {
        val Held = Lease ?: return
        val Running = SessionRegistry.Current(AccountId)?.Process ?: return
        Running.Live(
            "input.move",
            JSONObject()
                .put("client", ClientId())
                .put("lease", Held)
                .put("sequence", Sequence.getAndIncrement())
                .put("direction", JSONObject.NULL),
        )
    }

    private fun OnFrame(Frame: JSONObject) {
        if (Frame.optString("kind") == "joined") {
            val UserId = Frame.optLong("user_id")
            val Name = Frame.optString("user_name")
            if (UserId != 0L || Name.isNotBlank()) {
                AccountVault.RememberIdentity(AccountId, UserId, Name)
            }
        }
        if (Frame.optString("kind") == "clipboard") {
            val Text = Frame.optString("text")
            if (Text.isNotEmpty()) {
                val Clipboard = getSystemService(ClipboardManager::class.java)
                Clipboard.setPrimaryClip(ClipData.newPlainText("AndRove", Text))
            }
        }
        if (Frame.optString("kind") == "live_reply" && Frame.optLong("id") == AttachId && Frame.optBoolean("ok")) {
            val Next = Frame.optJSONObject("data")?.optString("lease").orEmpty()
            if (Next.isNotEmpty()) {
                Lease = Next
                val Follow = AfterAttach
                AfterAttach = null
                Follow?.invoke()
            }
        }
        if (Frame.optString("kind") == "live_reply" && !Frame.optBoolean("ok") && Frame.optLong("id") == AttachId) {
            Lease = null
            AfterAttach = null
        }
        ShowStored()
    }

    private fun ShowStored() {
        val Live = SessionRegistry.Current(AccountId)
        findViewById<TextView>(R.id.WorldSummary).text = Live?.Summary ?: "No client running. The log below is kept."
        findViewById<TextView>(R.id.SessionLog).text = SessionLog.Read(this, AccountId)
    }

    private fun Append(Text: String) {
        val Live = SessionRegistry.Current(AccountId)
        if (Live != null) {
            synchronized(Live.Log) {
                Live.Log.append(Text)
                Live.Log.append('\n')
            }
        }
        ShowStored()
    }

    companion object {
        const val ExtraId = "AccountId"
        const val ExtraPlace = "PlaceId"
    }
}
