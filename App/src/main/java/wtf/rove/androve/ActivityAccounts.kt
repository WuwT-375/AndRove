package wtf.rove.androve

import android.Manifest
import android.content.Intent
import android.content.pm.PackageManager
import android.os.Build
import android.os.Bundle
import android.widget.ArrayAdapter
import android.widget.Button
import android.widget.EditText
import android.widget.ListView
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

        findViewById<Button>(R.id.SavePlace).setOnClickListener {
            val PlaceId = findViewById<EditText>(R.id.HomePlaceField).text.toString().toLongOrNull() ?: 0L
            val JobId = findViewById<EditText>(R.id.HomeJobField).text.toString().trim()
            val Private = findViewById<EditText>(R.id.HomePrivateField).text.toString().trim()
            val Seconds = findViewById<EditText>(R.id.HomeSecondsField).text.toString().toIntOrNull() ?: 3600
            AppPrefs.SetHomeLaunch(this, PlaceId, JobId, Private, Seconds)
            findViewById<TextView>(R.id.HomeNote).text = Lang.T(this, "SavePlace") + " · " + PlaceId
        }
        findViewById<Button>(R.id.AddAccount).setOnClickListener {
            startActivity(Intent(this, ActivityAccountEditor::class.java))
        }
        findViewById<Button>(R.id.StartAll).setOnClickListener {
            SavePlaceSilent()
            findViewById<TextView>(R.id.HomeNote).text = SessionRegistry.LaunchSaved(this)
        }
        findViewById<Button>(R.id.StopAll).setOnClickListener {
            SessionRegistry.StopAll(this)
            findViewById<TextView>(R.id.HomeNote).text = Lang.T(this, "StopAll")
        }
        findViewById<ListView>(R.id.AccountList).setOnItemClickListener { _, _, Index, _ ->
            val Record = Rows[Index]
            startActivity(Intent(this, ActivitySession::class.java).putExtra(ActivitySession.ExtraId, Record.Id))
        }
        findViewById<ListView>(R.id.AccountList).setOnItemLongClickListener { _, _, Index, _ ->
            val Record = Rows[Index]
            startActivity(Intent(this, ActivityAccountEditor::class.java).putExtra(ActivityAccountEditor.ExtraId, Record.Id))
            true
        }
        window.decorView.setBackgroundColor(ThemeStore.Active(this).Background)
    }

    override fun onResume() {
        super.onResume()
        Tabs.Bind(this)
        Rows = AccountVault.List()
        val Lines = Rows.map { Record ->
            val Proxy = if (Record.Proxy.Host.isBlank()) Lang.T(this, "Direct") else "${Record.Proxy.Scheme} ${Record.Proxy.Host}:${Record.Proxy.Port}"
            val Cookie = if (Record.HasCookie) Lang.T(this, "CookieOk") else Lang.T(this, "CookieMissing")
            val Who = if (Record.UserName.isBlank()) Record.Label else "${Record.Label} · ${Record.UserName}"
            val Live = SessionRegistry.Current(Record.Id)
            val State = if (Live == null) "" else "\nLIVE · ${Live.Summary}"
            "$Who\n$Cookie · $Proxy$State"
        }
        findViewById<ListView>(R.id.AccountList).adapter = ArrayAdapter(this, R.layout.account_row, Lines)
        ThemeApply.PaintActivity(this)
    }

    private fun SavePlaceSilent() {
        val PlaceId = findViewById<EditText>(R.id.HomePlaceField).text.toString().toLongOrNull() ?: 0L
        val JobId = findViewById<EditText>(R.id.HomeJobField).text.toString().trim()
        val Private = findViewById<EditText>(R.id.HomePrivateField).text.toString().trim()
        val Seconds = findViewById<EditText>(R.id.HomeSecondsField).text.toString().toIntOrNull() ?: 3600
        AppPrefs.SetHomeLaunch(this, PlaceId, JobId, Private, Seconds)
    }
}
