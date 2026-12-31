package wtf.rove.androve

import android.graphics.SurfaceTexture
import android.os.Bundle
import android.view.MotionEvent
import android.view.Surface
import android.view.TextureView
import android.view.View
import android.view.WindowManager
import android.widget.AdapterView
import android.widget.ArrayAdapter
import android.widget.Button
import android.widget.LinearLayout
import android.widget.Spinner
import android.widget.TextView
import androidx.appcompat.app.AppCompatActivity

class ActivityPreview : AppCompatActivity() {
    override fun attachBaseContext(NewBase: android.content.Context) {
        super.attachBaseContext(Lang.ApplyLocale(NewBase))
    }

    private var Watching = false
    private var UserPick = false
    private var Full = false
    private var ShownIds = ""

    override fun onCreate(Saved: Bundle?) {
        super.onCreate(Saved)
        setContentView(R.layout.activity_preview)
        Tabs.Bind(this)
        CollisionHost.Density = resources.displayMetrics.density
        findViewById<Button>(R.id.StartRender).setOnClickListener { StartPicture() }
        findViewById<Button>(R.id.StopRender).setOnClickListener { StopPicture() }
        findViewById<Button>(R.id.FullScreen).setOnClickListener { SetFull(!Full) }
        findViewById<Button>(R.id.ExitFull).setOnClickListener { SetFull(false) }
        val Picture = findViewById<TextureView>(R.id.PictureSurface)
        Picture.isOpaque = true
        Picture.surfaceTextureListener = object : TextureView.SurfaceTextureListener {
            override fun onSurfaceTextureAvailable(Texture: SurfaceTexture, Width: Int, Height: Int) {
                CollisionHost.Attach(Surface(Texture), Width, Height)
            }

            override fun onSurfaceTextureSizeChanged(Texture: SurfaceTexture, Width: Int, Height: Int) {
                CollisionHost.Resize(Width, Height)
            }

            override fun onSurfaceTextureDestroyed(Texture: SurfaceTexture): Boolean {
                CollisionHost.Detach()
                return true
            }

            override fun onSurfaceTextureUpdated(Texture: SurfaceTexture) {
            }
        }
        Picture.setOnTouchListener { _, Event ->
            fun Say(Index: Int, Phase: Int) {
                CollisionHost.Touch(Event.getPointerId(Index), Phase, Event.getX(Index), Event.getY(Index))
            }
            when (Event.actionMasked) {
                MotionEvent.ACTION_DOWN, MotionEvent.ACTION_POINTER_DOWN -> Say(Event.actionIndex, 0)
                MotionEvent.ACTION_UP, MotionEvent.ACTION_POINTER_UP -> Say(Event.actionIndex, 2)
                MotionEvent.ACTION_MOVE -> for (Index in 0 until Event.pointerCount) Say(Index, 1)
                MotionEvent.ACTION_CANCEL -> for (Index in 0 until Event.pointerCount) Say(Index, 2)
            }
            true
        }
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
                CollisionHost.Select(Next)
                if (CollisionHost.WantsPicture && Next != CollisionHost.ShownId) {
                    CollisionHost.Show(Next)
                    Paint()
                }
            }

            override fun onNothingSelected(Parent: AdapterView<*>?) {
            }
        }
    }

    override fun onStart() {
        super.onStart()
        Watching = true
        CollisionHost.Sweep()
        Fill()
        Paint()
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
                    CollisionHost.Sweep()
                    Fill()
                    Paint()
                }
            }
        }, "AndRovePreview").start()
    }

    override fun onStop() {
        Watching = false
        window.clearFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)
        super.onStop()
    }

    private fun StartPicture() {
        val Ids = RunningIds()
        val Index = findViewById<Spinner>(R.id.ProfilePick).selectedItemPosition
        if (Index !in Ids.indices) {
            findViewById<TextView>(R.id.CollisionText).text = "Join a profile first"
            return
        }
        CollisionHost.Show(Ids[Index])
        if (CollisionHost.WantsPicture) {
            window.addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)
        }
        Paint()
    }

    private fun StopPicture() {
        CollisionHost.Hide()
        window.clearFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)
        Paint()
    }

    private fun Paint() {
        findViewById<TextView>(R.id.CollisionText).text = CollisionHost.StatusOf(CollisionHost.BoundId)
        findViewById<TextView>(R.id.StageNote).visibility = if (CollisionHost.WantsPicture) View.GONE else View.VISIBLE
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
            listOf(Lang.T(this, "NoRunning"))
        } else {
            Ids.map { Item ->
                val Live = SessionRegistry.Current(Item)
                val Name = Live?.Secret?.Record?.Label ?: Item
                val Physics = if (Live?.Options?.Physics == true) Lang.T(this, "PhysicsOn") else Lang.T(this, "PhysicsOff")
                "$Name · $Physics"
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
