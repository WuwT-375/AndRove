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
    override fun attachBaseContext(NewBase: android.content.Context) {
        super.attachBaseContext(Lang.ApplyLocale(NewBase))
    }

    private var AccountId: String? = null
    private var Probe: SessionProcess? = null
    private var IgnorePreset = true
    private val Presets = listOf("phone", "windows", "macos", "custom")

    override fun onCreate(Saved: Bundle?) {
        super.onCreate(Saved)
        setContentView(R.layout.activity_account_editor)
        AccountId = intent.getStringExtra(ExtraId)
        val Schemes = findViewById<Spinner>(R.id.ProxyScheme)
        val Modes = findViewById<Spinner>(R.id.ProxyMode)
        Modes.adapter = ArrayAdapter(this, R.layout.account_row, listOf("manual", "dynamic", "direct"))
        Schemes.adapter = ArrayAdapter(this, android.R.layout.simple_spinner_dropdown_item, listOf("socks5", "http"))
        val Preset = findViewById<Spinner>(R.id.DevicePreset)
        Preset.adapter = ArrayAdapter(this, android.R.layout.simple_spinner_dropdown_item, Presets)
        Preset.onItemSelectedListener = object : android.widget.AdapterView.OnItemSelectedListener {
            override fun onItemSelected(Parent: android.widget.AdapterView<*>?, View: android.view.View?, Index: Int, RowId: Long) {
                if (IgnorePreset) {
                    IgnorePreset = false
                    return
                }
                if (Index !in Presets.indices || Presets[Index] == "custom") {
                    return
                }
                ShowDevice(PresetDevice(Presets[Index]))
            }

            override fun onNothingSelected(Parent: android.widget.AdapterView<*>?) {
            }
        }
        val Existing = AccountId?.let { AccountVault.LoadSecret(it) }
        if (Existing != null) {
            findViewById<EditText>(R.id.LabelField).setText(Existing.Record.Label)
            findViewById<EditText>(R.id.ProxyHost).setText(Existing.Record.Proxy.Host)
            findViewById<EditText>(R.id.ProxyPort).setText(Existing.Record.Proxy.Port.toString())
            findViewById<EditText>(R.id.ProxyUser).setText(Existing.Record.Proxy.User)
            findViewById<EditText>(R.id.ProxyPassword).setText(Existing.Record.Proxy.Password)
            findViewById<EditText>(R.id.LuaMemory).setText(Existing.Record.LuaMemoryMib.toString())
            findViewById<CheckBox>(R.id.PhysicsBox).isChecked = Existing.Record.Physics
            findViewById<CheckBox>(R.id.LightweightBox).isChecked = Existing.Record.Lightweight
            Schemes.setSelection(if (Existing.Record.Proxy.Scheme == "http") 1 else 0)
            val ModeIndex = listOf("manual", "dynamic", "direct").indexOf(Existing.Record.ProxyMode).coerceAtLeast(0)
            Modes.setSelection(ModeIndex)
            val Index = Presets.indexOf(Existing.Record.Device.Preset).coerceAtLeast(0)
            Preset.setSelection(Index)
            ShowDevice(Existing.Record.Device)
            findViewById<EditText>(R.id.CookieField).hint = if (Existing.Record.HasCookie) {
                "Cookie saved in the Keystore. Paste a new one to replace it."
            } else {
                ".ROBLOSECURITY"
            }
        } else {
            ShowDevice(DeviceIdentity.Phone(this))
        }
        findViewById<Button>(R.id.FillPhone).setOnClickListener {
            Preset.setSelection(0)
            ShowDevice(DeviceIdentity.Phone(this))
        }
        findViewById<Button>(R.id.SaveAccount).setOnClickListener { Save() }
        findViewById<Button>(R.id.DeleteAccount).setOnClickListener {
            AccountId?.let { AccountVault.Delete(it) }
            finish()
        }
        findViewById<Button>(R.id.TestProxy).setOnClickListener { TestProxy() }
    }

    private fun PresetDevice(Name: String): DeviceRecord {
        val Phone = DeviceIdentity.Phone(this)
        return when (Name) {
            "windows" -> Phone.copy(Preset = "windows", UserAgent = "", OsPlatform = "Windows", OsName = "Windows")
            "macos" -> Phone.copy(Preset = "macos", UserAgent = "", OsPlatform = "OSX", OsName = "MacOS")
            "custom" -> ReadDevice().copy(Preset = "custom")
            else -> Phone
        }
    }

    private fun ShowDevice(Device: DeviceRecord) {
        findViewById<EditText>(R.id.UserAgent).setText(Device.UserAgent)
        findViewById<EditText>(R.id.OsPlatform).setText(Device.OsPlatform)
        findViewById<EditText>(R.id.OsName).setText(Device.OsName)
        findViewById<EditText>(R.id.Fingerprint).setText(Device.Fingerprint)
    }

    private fun ReadDevice(): DeviceRecord {
        val Preset = findViewById<Spinner>(R.id.DevicePreset).selectedItem?.toString() ?: "phone"
        val Finger = findViewById<EditText>(R.id.Fingerprint).text.toString().trim()
        return DeviceRecord(
            Preset = Preset,
            UserAgent = findViewById<EditText>(R.id.UserAgent).text.toString().trim(),
            OsPlatform = findViewById<EditText>(R.id.OsPlatform).text.toString().trim(),
            OsName = findViewById<EditText>(R.id.OsName).text.toString().trim(),
            Fingerprint = Finger.ifBlank { DeviceIdentity.Phone(this).Fingerprint },
        )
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
                ProxyMode = findViewById<Spinner>(R.id.ProxyMode).selectedItem.toString(),
                Device = ReadDevice(),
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
                ProxyMode = findViewById<Spinner>(R.id.ProxyMode).selectedItem.toString(),
                Device = ReadDevice(),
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
