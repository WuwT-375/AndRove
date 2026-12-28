package wtf.rove.androve

import android.Manifest
import android.content.Intent
import android.content.pm.PackageManager
import android.os.Build
import android.os.Bundle
import android.widget.ArrayAdapter
import android.widget.Button
import android.widget.ListView
import android.widget.TextView
import androidx.appcompat.app.AppCompatActivity
import androidx.core.app.ActivityCompat
import androidx.core.content.ContextCompat

class ActivityAccounts : AppCompatActivity() {
    private lateinit var Rows: List<AccountRecord>

    override fun onCreate(Saved: Bundle?) {
        super.onCreate(Saved)
        setContentView(R.layout.activity_accounts)
        Tabs.Bind(this)
        if (Build.VERSION.SDK_INT >= 33 && ContextCompat.checkSelfPermission(this, Manifest.permission.POST_NOTIFICATIONS) != PackageManager.PERMISSION_GRANTED) {
            ActivityCompat.requestPermissions(this, arrayOf(Manifest.permission.POST_NOTIFICATIONS), 1)
        }
        findViewById<Button>(R.id.AddAccount).setOnClickListener {
            startActivity(Intent(this, ActivityAccountEditor::class.java))
        }
        findViewById<Button>(R.id.StartAll).setOnClickListener {
            findViewById<TextView>(R.id.HomeNote).text = SessionRegistry.LaunchSaved(this)
        }
        findViewById<Button>(R.id.StopAll).setOnClickListener {
            SessionRegistry.StopAll(this)
            findViewById<TextView>(R.id.HomeNote).text = "Stopped every running profile"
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
    }

    override fun onResume() {
        super.onResume()
        Rows = AccountVault.List()
        val Lines = Rows.map { Record ->
            val Proxy = if (Record.Proxy.Host.isBlank()) "direct" else "${Record.Proxy.Scheme} ${Record.Proxy.Host}:${Record.Proxy.Port}"
            val Cookie = if (Record.HasCookie) "cookie in keystore" else "no cookie"
            val Who = if (Record.UserName.isBlank()) Record.Label else "${Record.Label} · ${Record.UserName}"
            val Live = SessionRegistry.Current(Record.Id)
            val State = if (Live == null) "" else "\nLIVE · ${Live.Summary}"
            "$Who\n$Cookie · $Proxy$State"
        }
        findViewById<ListView>(R.id.AccountList).adapter = ArrayAdapter(this, R.layout.account_row, Lines)
    }
}
