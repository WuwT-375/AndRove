package wtf.rove.androve

import android.os.Bundle
import android.view.View
import android.view.WindowManager
import android.widget.AdapterView
import android.widget.ArrayAdapter
import android.widget.Button
import android.widget.FrameLayout
import android.widget.LinearLayout
import android.widget.Spinner
import android.widget.TextView
import androidx.appcompat.app.AppCompatActivity
import frozen.engine.Engine
import frozen.engine.FrozenView

class ActivityPreview : AppCompatActivity() {
    private var Watching = false
    private var UserPick = false
    private var Full = false
    private var Opening = false
    private var Picture: FrozenView? = null
    private var ShownIds = ""
    private var ViewId: String? = null
    private var ViewTicket: Int = 0
    private val Slot = CollisionHost.Stroke()

    override fun onCreate(Saved: Bundle?) {
        super.onCreate(Saved)
        setContentView(R.layout.activity_preview)
        Tabs.Bind(this)
        findViewById<Button>(R.id.StartRender).setOnClickListener { StartPicture() }
        findViewById<Button>(R.id.StopRender).setOnClickListener { StopPicture() }
        findViewById<Button>(R.id.FullScreen).setOnClickListener { SetFull(!Full) }
        findViewById<Button>(R.id.ExitFull).setOnClickListener { SetFull(false) }
        val Pick = findViewById<Spinner>(R.id.ProfilePick)
        Pick.setOnTouchListener { _, _ ->
            UserPick = true
            false
        }
        Pick.onItemSelectedListener = object : AdapterView.OnItemSelectedListener {
            override fun onItemSelected(Parent: AdapterView<*>?, Row: View?, Index: Int, Id: Long) {
                if (!UserPick) {
                    return
                }
                UserPick = false
                val Ids = RunningIds()
                if (Index !in Ids.indices) {
                    return
                }
                val Next = Ids[Index]
                if (Next == CollisionHost.BoundId) {
                    return
                }
                CollisionHost.Bind(Next)
                if (CollisionHost.WantsPicture) {
                    Park()
                    Open()
                }
            }

            override fun onNothingSelected(Parent: AdapterView<*>?) {
            }
        }
    }

    override fun onStart() {
        super.onStart()
        Watching = true
        Fill()
        if (CollisionHost.WantsPicture) {
            Open()
        }
        Thread({
            while (Watching) {
                try {
                    Thread.sleep(400)
                } catch (Ignored: InterruptedException) {
                    break
                }
                if (!Watching) {
                    break
                }
                runOnUiThread {
                    if (!Watching) {
                        return@runOnUiThread
                    }
                    Fill()
                    findViewById<TextView>(R.id.CollisionText).text = CollisionHost.Status
                    if (Picture != null && !CollisionHost.Holds(ViewId, ViewTicket)) {
                        Park()
                    }
                    if (CollisionHost.WantsPicture && Picture == null && !Opening) {
                        Open()
                    }
                }
            }
        }, "AndRovePreview").start()
    }

    override fun onStop() {
        Watching = false
        Park()
        super.onStop()
    }

    private fun StartPicture() {
        val Ids = RunningIds()
        val Index = findViewById<Spinner>(R.id.ProfilePick).selectedItemPosition
        if (Index !in Ids.indices) {
            findViewById<TextView>(R.id.CollisionText).text = "Join a profile first"
            return
        }
        CollisionHost.Bind(Ids[Index])
        CollisionHost.WantsPicture = true
        Open()
    }

    private fun StopPicture() {
        CollisionHost.WantsPicture = false
        ReleaseKeys()
        Park()
    }

    private fun Open() {
        if (Picture != null || Opening || !CollisionHost.WantsPicture) {
            return
        }
        val Id = CollisionHost.BoundId
        if (Id == null) {
            findViewById<TextView>(R.id.CollisionText).text = "Join a profile first"
            return
        }
        val Ticket = CollisionHost.Generation
        Opening = true
        CollisionHost.StopHeadless {
            runOnUiThread {
                Opening = false
                if (!Watching || isFinishing || !CollisionHost.WantsPicture || !CollisionHost.Holds(Id, Ticket)) {
                    CollisionHost.StartHeadless()
                    return@runOnUiThread
                }
                Mount(Id, Ticket)
            }
        }
    }

    private fun Mount(Id: String, Ticket: Int) {
        if (Picture != null) {
            return
        }
        CollisionHost.PictureLive = true
        val Stage = findViewById<FrameLayout>(R.id.Stage)
        lateinit var View: FrozenView
        View = FrozenView(this) { Core ->
            try {
                CollisionHost.Boot(Core, true, Id)
                View.Post { Next -> Tick(View, Next, Id, Ticket) }
            } catch (Error: Throwable) {
                CollisionHost.Status = "Picture failed to start"
            }
        }
        Picture = View
        ViewId = Id
        ViewTicket = Ticket
        Slot.AppliedKey = 0
        Slot.BodyQuiet = false
        Slot.SentX = 0f
        Slot.SentZ = 0f
        Slot.SentYaw = 999f
        Slot.SentLeap = false
        Slot.LastAsk = 0
        Stage.addView(View, 0, FrameLayout.LayoutParams(FrameLayout.LayoutParams.MATCH_PARENT, FrameLayout.LayoutParams.MATCH_PARENT))
        findViewById<TextView>(R.id.StageNote).visibility = android.view.View.GONE
        window.addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)
        View.requestFocus()
    }

    private fun Tick(View: FrozenView, Core: Engine, Id: String, Ticket: Int) {
        if (Picture !== View || !CollisionHost.Holds(Id, Ticket) || !CollisionHost.WantsPicture) {
            return
        }
        CollisionHost.Pump(Core, true, Slot)
        CollisionHost.Sense(Core, true, Slot)
        View.post {
            if (Picture === View) {
                View.Post { Next -> Tick(View, Next, Id, Ticket) }
            }
        }
    }

    private fun Park() {
        val View = Picture
        if (View == null) {
            CollisionHost.PictureLive = false
            if (!Opening) {
                CollisionHost.StartHeadless()
            }
            return
        }
        Picture = null
        ViewId = null
        CollisionHost.PictureLive = false
        findViewById<FrameLayout>(R.id.Stage).removeView(View)
        View.Close()
        findViewById<TextView>(R.id.StageNote).visibility = android.view.View.VISIBLE
        window.clearFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)
        if (!Opening) {
            CollisionHost.StartHeadless()
        }
    }

    private fun ReleaseKeys() {
        val Id = CollisionHost.BoundId ?: return
        SessionRegistry.ExecuteQuiet(
            Id,
            "AndRove.Move(0, 0)\nlocal Cam = workspace.CurrentCamera\nif Cam then Cam.CameraType = Enum.CameraType.Custom end\n",
        )
    }

    private fun SetFull(On: Boolean) {
        Full = On
        findViewById<View>(R.id.PreviewTabs).visibility = if (On) View.GONE else View.VISIBLE
        findViewById<View>(R.id.PreviewChrome).visibility = if (On) View.GONE else View.VISIBLE
        findViewById<Button>(R.id.ExitFull).visibility = if (On) View.VISIBLE else View.GONE
        val Pad = if (On) 0 else (12 * resources.displayMetrics.density).toInt()
        findViewById<LinearLayout>(R.id.PreviewRoot).setPadding(Pad, Pad, Pad, Pad)
        if (On) {
            window.addFlags(WindowManager.LayoutParams.FLAG_FULLSCREEN)
        } else {
            window.clearFlags(WindowManager.LayoutParams.FLAG_FULLSCREEN)
        }
    }

    private fun Fill() {
        val Ids = RunningIds()
        val Key = Ids.joinToString(",")
        val Pick = findViewById<Spinner>(R.id.ProfilePick)
        if (Key == ShownIds && Pick.adapter != null) {
            return
        }
        ShownIds = Key
        val Labels = if (Ids.isEmpty()) {
            listOf("No running profile")
        } else {
            Ids.map { Item ->
                val Record = SessionRegistry.Current(Item)?.Secret?.Record
                val Name = Record?.Label ?: Item
                val Head = if (Record?.Lightweight == true) "headless" else "running"
                "$Name · $Head"
            }
        }
        UserPick = false
        Pick.adapter = ArrayAdapter(this, R.layout.account_row, Labels)
        val Index = Ids.indexOf(CollisionHost.BoundId)
        if (Index >= 0) {
            Pick.setSelection(Index)
        }
        findViewById<Button>(R.id.StartRender).isEnabled = Ids.isNotEmpty()
    }

    private fun RunningIds(): List<String> {
        return SessionRegistry.Running().map { Live -> Live.Secret.Record.Id }
    }
}
