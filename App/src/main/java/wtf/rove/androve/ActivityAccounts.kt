package wtf.rove.androve

import android.Manifest
import android.content.Intent
import android.content.pm.PackageManager
import android.os.Build
import android.os.Bundle
import android.view.View
import android.view.inputmethod.EditorInfo
import android.widget.Button
import android.widget.EditText
import android.widget.LinearLayout
import android.widget.ScrollView
import android.widget.TextView
import androidx.appcompat.app.AppCompatActivity
import androidx.core.app.ActivityCompat
import androidx.core.content.ContextCompat

class ActivityAccounts : AppCompatActivity() {
    private lateinit var Rows: List<AccountRecord>

    override fun attachBaseContext(NewBase: android.content.Context) {
        super.attachBaseContext(Lang.ApplyLocale(NewBase))
    }

    override fun onCreate(Saved: Bundle?) {
        super.onCreate(Saved)
        setContentView(R.layout.activity_accounts)
        Tabs.Bind(this)
        if (Build.VERSION.SDK_INT >= 33 && ContextCompat.checkSelfPermission(this, Manifest.permission.POST_NOTIFICATIONS) != PackageManager.PERMISSION_GRANTED) {
            ActivityCompat.requestPermissions(this, arrayOf(Manifest.permission.POST_NOTIFICATIONS), 1)
        }
        findViewById<TextView>(R.id.HomeTitle).text = Lang.T(this, "ProfilesTitle")
        findViewById<TextView>(R.id.HomeHint).text = Lang.T(this, "ProfilesHint")
        findViewById<EditText>(R.id.HomePlaceField).hint = Lang.T(this, "PlaceId")
        findViewById<EditText>(R.id.HomeJobField).hint = Lang.T(this, "JobId")
        findViewById<EditText>(R.id.HomePrivateField).hint = Lang.T(this, "PrivateLink")
        findViewById<EditText>(R.id.HomeSecondsField).hint = Lang.T(this, "Seconds")
        findViewById<Button>(R.id.SavePlace).text = Lang.T(this, "SavePlace")
        findViewById<Button>(R.id.StartAll).text = Lang.T(this, "StartAll")
        findViewById<Button>(R.id.StopAll).text = Lang.T(this, "StopAll")
        findViewById<Button>(R.id.AddAccount).text = Lang.T(this, "NewAccount")

        val Place = AppPrefs.HomePlaceId(this)
        if (Place > 0L) {
            findViewById<EditText>(R.id.HomePlaceField).setText(Place.toString())
        }
        findViewById<EditText>(R.id.HomeJobField).setText(AppPrefs.HomeJobId(this))
        findViewById<EditText>(R.id.HomePrivateField).setText(AppPrefs.HomePrivateLink(this))
        findViewById<EditText>(R.id.HomeSecondsField).setText(AppPrefs.HomeSeconds(this).toString())

        WireField(findViewById(R.id.HomePlaceField))
        WireField(findViewById(R.id.HomeJobField))
        WireField(findViewById(R.id.HomePrivateField))
        WireField(findViewById(R.id.HomeSecondsField))

        findViewById<Button>(R.id.SavePlace).setOnClickListener {
            SavePlaceSilent()
            findViewById<TextView>(R.id.HomeNote).text = Lang.T(this, "SavePlace") + " · " +
                (findViewById<EditText>(R.id.HomePlaceField).text.toString().toLongOrNull() ?: 0L)
        }
        findViewById<Button>(R.id.AddAccount).setOnClickListener {
            startActivity(Intent(this, ActivityAccountEditor::class.java))
        }
        findViewById<Button>(R.id.StartAll).setOnClickListener {
            SavePlaceSilent()
            findViewById<TextView>(R.id.HomeNote).text = SessionRegistry.LaunchSaved(this)
        }
        findViewById<Button>(R.id.SafeStop).setOnClickListener {
            val Minutes = AppPrefs.SafeStopMinutes(this)
            SessionRegistry.SafeStopAll(this, Minutes)
            findViewById<TextView>(R.id.HomeNote).text = "Safe stop over $Minutes minutes"
        }
        findViewById<Button>(R.id.StopAll).setOnClickListener {
            SessionRegistry.StopAll(this)
            findViewById<TextView>(R.id.HomeNote).text = Lang.T(this, "StopAll")
        }
        window.decorView.setBackgroundColor(ThemeStore.Active(this).Background)
    }

    override fun onResume() {
        super.onResume()
        Tabs.Bind(this)
        FillAccounts()
        ThemeApply.PaintActivity(this)
        // Keep typed seconds/place after resume; do not overwrite focused fields.
    }

    private fun WireField(Field: EditText) {
        Field.isEnabled = true
        Field.isFocusable = true
        Field.isFocusableInTouchMode = true
        Field.isCursorVisible = true
        Field.setOnFocusChangeListener { View, HasFocus ->
            if (HasFocus) {
                View.post {
                    val Scroll = findViewById<ScrollView>(R.id.HomeScroll)
                    Scroll.smoothScrollTo(0, (View.top + (View.parent as View).top).coerceAtLeast(0))
                }
            }
        }
        Field.setOnEditorActionListener { _, Action, _ ->
            if (Action == EditorInfo.IME_ACTION_DONE) {
                SavePlaceSilent()
                Field.clearFocus()
                true
            } else {
                false
            }
        }
    }

    private fun FillAccounts() {
        Rows = AccountVault.List()
        val Box = findViewById<LinearLayout>(R.id.AccountListBox)
        Box.removeAllViews()
        val Theme = ThemeStore.Active(this)
        val Density = resources.displayMetrics.density
        if (Rows.isEmpty()) {
            val Empty = TextView(this)
            Empty.text = Lang.T(this, "NewAccount")
            Empty.setTextColor(Theme.Muted)
            Empty.setPadding(0, (8 * Density).toInt(), 0, (8 * Density).toInt())
            Box.addView(Empty)
            return
        }
        for (Index in Rows.indices) {
            val Record = Rows[Index]
            val Proxy = if (Record.Proxy.Host.isBlank()) Lang.T(this, "Direct") else "${Record.Proxy.Scheme} ${Record.Proxy.Host}:${Record.Proxy.Port}"
            val Cookie = if (Record.HasCookie) Lang.T(this, "CookieOk") else Lang.T(this, "CookieMissing")
            val Who = if (Record.UserName.isBlank()) Record.Label else "${Record.Label} · ${Record.UserName}"
            val Live = SessionRegistry.Current(Record.Id)
            val State = if (Live == null) "" else "\nLIVE · ${Live.Summary}"
            val Row = TextView(this)
            Row.text = "$Who\n$Cookie · $Proxy$State"
            Row.setTextColor(Theme.Text)
            Row.setBackgroundColor(Theme.Card)
            Row.setPadding((12 * Density).toInt(), (12 * Density).toInt(), (12 * Density).toInt(), (12 * Density).toInt())
            val Params = LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.MATCH_PARENT,
                LinearLayout.LayoutParams.WRAP_CONTENT,
            )
            Params.bottomMargin = (8 * Density).toInt()
            Row.layoutParams = Params
            Row.setOnClickListener {
                startActivity(Intent(this, ActivitySession::class.java).putExtra(ActivitySession.ExtraId, Record.Id))
            }
            Row.setOnLongClickListener {
                startActivity(Intent(this, ActivityAccountEditor::class.java).putExtra(ActivityAccountEditor.ExtraId, Record.Id))
                true
            }
            Box.addView(Row)
        }
    }

    private fun SavePlaceSilent() {
        val PlaceId = findViewById<EditText>(R.id.HomePlaceField).text.toString().toLongOrNull() ?: 0L
        val JobId = findViewById<EditText>(R.id.HomeJobField).text.toString().trim()
        val Private = findViewById<EditText>(R.id.HomePrivateField).text.toString().trim()
        val Seconds = findViewById<EditText>(R.id.HomeSecondsField).text.toString().toIntOrNull() ?: 3600
        AppPrefs.SetHomeLaunch(this, PlaceId, JobId, Private, Seconds)
    }
}
