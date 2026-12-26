package wtf.rove.androve

import android.os.Bundle
import android.widget.ArrayAdapter
import android.widget.Button
import android.widget.CheckBox
import android.widget.EditText
import android.widget.Spinner
import android.widget.TextView
import android.widget.Toast
import androidx.appcompat.app.AppCompatActivity
import org.json.JSONObject

class ActivityAccountEditor : AppCompatActivity() {
    private var AccountId: String? = null
    private var Probe: SessionProcess? = null

    override fun onCreate(Saved: Bundle?) {
        super.onCreate(Saved)
        setContentView(R.layout.activity_account_editor)
        AccountId = intent.getStringExtra(ExtraId)
        val Schemes = findViewById<Spinner>(R.id.ProxyScheme)
        Schemes.adapter = ArrayAdapter(this, android.R.layout.simple_spinner_dropdown_item, listOf("socks5", "http"))
        AccountId?.let { Id ->
            val Secret = AccountVault.LoadSecret(Id) ?: return@let
            findViewById<EditText>(R.id.LabelField).setText(Secret.Record.Label)
            findViewById<EditText>(R.id.ProxyHost).setText(Secret.Record.Proxy.Host)
            findViewById<EditText>(R.id.ProxyPort).setText(Secret.Record.Proxy.Port.toString())
            findViewById<EditText>(R.id.ProxyUser).setText(Secret.Record.Proxy.User)
            findViewById<EditText>(R.id.ProxyPassword).setText(Secret.Record.Proxy.Password)
            findViewById<EditText>(R.id.LuaMemory).setText(Secret.Record.LuaMemoryMib.toString())
            findViewById<CheckBox>(R.id.PhysicsBox).isChecked = Secret.Record.Physics
            findViewById<CheckBox>(R.id.LightweightBox).isChecked = Secret.Record.Lightweight
            Schemes.setSelection(if (Secret.Record.Proxy.Scheme == "http") 1 else 0)
            findViewById<EditText>(R.id.CookieField).hint = if (Secret.Record.HasCookie) {
                "Cookie saved in the Keystore. Paste a new one to replace it."
            } else {
                ".ROBLOSECURITY"
            }
        }
        findViewById<Button>(R.id.SaveAccount).setOnClickListener { Save() }
        findViewById<Button>(R.id.DeleteAccount).setOnClickListener {
            AccountId?.let { AccountVault.Delete(it) }
            finish()
        }
        findViewById<Button>(R.id.TestProxy).setOnClickListener { TestProxy() }
    }

    private fun ReadProxy(): ProxyRecord {
        val Scheme = findViewById<Spinner>(R.id.ProxyScheme).selectedItem.toString()
        val Host = findViewById<EditText>(R.id.ProxyHost).text.toString().trim()
        val Port = findViewById<EditText>(R.id.ProxyPort).text.toString().toIntOrNull() ?: 1080
        val User = findViewById<EditText>(R.id.ProxyUser).text.toString()
        val Password = findViewById<EditText>(R.id.ProxyPassword).text.toString()
        return ProxyRecord(Scheme, Host, Port, User, Password)
    }

    private fun Save() {
        try {
            val CookieText = findViewById<EditText>(R.id.CookieField).text.toString()
            val Memory = findViewById<EditText>(R.id.LuaMemory).text.toString().toIntOrNull() ?: 512
            AccountVault.Save(
                Id = AccountId,
                Label = findViewById<EditText>(R.id.LabelField).text.toString().trim(),
                CookieRaw = CookieText,
                Proxy = ReadProxy(),
                LuaMemoryMib = Memory,
                Physics = findViewById<CheckBox>(R.id.PhysicsBox).isChecked,
                Lightweight = findViewById<CheckBox>(R.id.LightweightBox).isChecked,
            )
            Toast.makeText(this, "Saved", Toast.LENGTH_SHORT).show()
            finish()
        } catch (Error: Exception) {
            Toast.makeText(this, Error.message ?: "Could not save", Toast.LENGTH_LONG).show()
        }
    }

    private fun TestProxy() {
        val Proxy = ReadProxy()
        if (Proxy.IsEmpty()) {
            Toast.makeText(this, "Enter a proxy host first", Toast.LENGTH_SHORT).show()
            return
        }
        SaveQuiet()
        val Id = AccountId ?: return
        val Secret = AccountVault.LoadSecret(Id) ?: return
        Probe?.Leave()
        val Log = findViewById<TextView>(R.id.EditorLog)
        Log.text = "Testing the account proxy…"
        val Options = LaunchOptions(
            PlaceId = 0,
            JobId = "",
            PrivateLink = "",
            Sandbox = true,
            Seconds = 30,
            LuaMemoryMib = 512,
            Physics = false,
            Lightweight = true,
            Afk = false,
            AfkFps = null,
            JoinOnly = false,
            SaveGameDir = "",
            PurchasesJson = "",
            ProxyCheckOnly = true,
        )
        val Session = SessionProcess(this, Secret, Options, { Frame ->
            runOnUiThread {
                Log.append("\n" + Frame.toString())
                if (Frame.optString("kind") == "proxy_check") {
                    val Report = Frame.optJSONObject("report") ?: JSONObject()
                    Log.append("\n" + Report.toString(2))
                }
            }
        }, { Code ->
            runOnUiThread { Log.append("\nproxy check exit $Code") }
        })
        Probe = Session
        Thread { Session.Start() }.start()
    }

    private fun SaveQuiet() {
        try {
            val CookieText = findViewById<EditText>(R.id.CookieField).text.toString()
            val Memory = findViewById<EditText>(R.id.LuaMemory).text.toString().toIntOrNull() ?: 512
            AccountVault.Save(
                Id = AccountId,
                Label = findViewById<EditText>(R.id.LabelField).text.toString().trim().ifBlank { "Account" },
                CookieRaw = CookieText,
                Proxy = ReadProxy(),
                LuaMemoryMib = Memory,
                Physics = findViewById<CheckBox>(R.id.PhysicsBox).isChecked,
                Lightweight = findViewById<CheckBox>(R.id.LightweightBox).isChecked,
            )
            if (AccountId == null) {
                AccountId = AccountVault.List().lastOrNull()?.Id
            }
        } catch (Error: Exception) {
            Toast.makeText(this, Error.message ?: "Could not save", Toast.LENGTH_LONG).show()
        }
    }

    override fun onDestroy() {
        Probe?.Leave()
        super.onDestroy()
    }

    companion object {
        const val ExtraId = "AccountId"
    }
}
