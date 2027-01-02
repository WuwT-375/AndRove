package wtf.rove.androve

import android.content.Intent
import android.os.Bundle
import android.text.Editable
import android.text.TextWatcher
import android.view.View
import android.widget.AdapterView
import android.widget.ArrayAdapter
import android.widget.Button
import android.widget.EditText
import android.widget.Spinner
import android.widget.Switch
import android.widget.TextView
import androidx.appcompat.app.AlertDialog
import androidx.appcompat.app.AppCompatActivity

class ActivitySettings : AppCompatActivity() {
    private var Themes: List<AppTheme> = emptyList()
    private var UserPick = false

    override fun attachBaseContext(NewBase: android.content.Context) {
        super.attachBaseContext(Lang.ApplyLocale(NewBase))
    }

    override fun onCreate(Saved: Bundle?) {
        super.onCreate(Saved)
        setContentView(R.layout.activity_settings)
        Tabs.Bind(this)
        findViewById<TextView>(R.id.SettingsTitle).text = Lang.T(this, "SettingsTitle")
        findViewById<TextView>(R.id.LanguageLabel).text = Lang.T(this, "Language")
        findViewById<TextView>(R.id.NotificationsLabel).text = Lang.T(this, "Notifications")
        findViewById<TextView>(R.id.NotificationsHint).text = Lang.T(this, "NotificationsHint")
        findViewById<TextView>(R.id.ThemeLabel).text = Lang.T(this, "Theme")
        findViewById<Button>(R.id.NewTheme).text = Lang.T(this, "NewTheme")
        findViewById<Button>(R.id.EditTheme).text = Lang.T(this, "EditTheme")
        findViewById<Button>(R.id.DeleteTheme).text = Lang.T(this, "DeleteTheme")

        val Language = findViewById<Spinner>(R.id.LanguagePick)
        val LanguageCodes = listOf("system", "en", "ru")
        val LanguageLabels = listOf(
            Lang.T(this, "LanguageSystem"),
            Lang.T(this, "LanguageEn"),
            Lang.T(this, "LanguageRu"),
        )
        Language.adapter = ArrayAdapter(this, R.layout.account_row, LanguageLabels)
        Language.setSelection(LanguageCodes.indexOf(AppPrefs.Language(this)).coerceAtLeast(0))
        Language.onItemSelectedListener = object : AdapterView.OnItemSelectedListener {
            override fun onItemSelected(Parent: AdapterView<*>?, Row: View?, Index: Int, Id: Long) {
                val Code = LanguageCodes.getOrNull(Index) ?: return
                if (Code == AppPrefs.Language(this@ActivitySettings)) {
                    return
                }
                AppPrefs.SetLanguage(this@ActivitySettings, Code)
                recreate()
            }

            override fun onNothingSelected(Parent: AdapterView<*>?) {
            }
        }

        val Notify = findViewById<Switch>(R.id.NotificationsSwitch)
        Notify.isChecked = AppPrefs.NotificationsOn(this)
        Notify.setOnCheckedChangeListener { _, On ->
            AppPrefs.SetNotificationsOn(this, On)
            if (!On && RootKeepAlive.HasRoot()) {
                RootKeepAlive.SoftProtect()
            }
            SessionPresence.Refresh(this)
        }

        findViewById<EditText>(R.id.MaxPerVpn).setText(AppPrefs.MaxProfilesPerVpn(this).toString())
        findViewById<EditText>(R.id.MaxPerVpn).addTextChangedListener(object : TextWatcher {
            override fun beforeTextChanged(s: CharSequence?, start: Int, count: Int, after: Int) {}
            override fun onTextChanged(s: CharSequence?, start: Int, before: Int, count: Int) {}
            override fun afterTextChanged(s: Editable?) {
                val Value = s?.toString()?.toIntOrNull() ?: return
                AppPrefs.SetMaxProfilesPerVpn(this@ActivitySettings, Value)
            }
        })
        findViewById<EditText>(R.id.SafeStopMinutes).setText(AppPrefs.SafeStopMinutes(this).toString())
        VpnPool.EnsureLoaded(this)
        findViewById<TextView>(R.id.VpnPoolStatus).text = "VPN pool: " + VpnPool.Status()
        findViewById<EditText>(R.id.MaxPerVpn).setOnFocusChangeListener { _, HasFocus ->
            if (!HasFocus) {
                val Value = findViewById<EditText>(R.id.MaxPerVpn).text.toString().toIntOrNull() ?: 3
                AppPrefs.SetMaxProfilesPerVpn(this, Value)
            }
        }
        findViewById<EditText>(R.id.SafeStopMinutes).setOnFocusChangeListener { _, HasFocus ->
            if (!HasFocus) {
                val Value = findViewById<EditText>(R.id.SafeStopMinutes).text.toString().toIntOrNull() ?: 30
                AppPrefs.SetSafeStopMinutes(this, Value)
            }
        }
        findViewById<TextView>(R.id.RootStatus).text = if (RootKeepAlive.HasRoot()) {
            Lang.T(this, "RootFound")
        } else {
            Lang.T(this, "RootMissing")
        }

        findViewById<Button>(R.id.NewTheme).setOnClickListener {
            startActivity(Intent(this, ActivityThemeEditor::class.java))
        }
        findViewById<Button>(R.id.EditTheme).setOnClickListener {
            val Theme = Themes.getOrNull(findViewById<Spinner>(R.id.ThemePick).selectedItemPosition) ?: return@setOnClickListener
            startActivity(
                Intent(this, ActivityThemeEditor::class.java).putExtra(ActivityThemeEditor.ExtraId, Theme.Id),
            )
        }
        findViewById<Button>(R.id.DeleteTheme).setOnClickListener {
            val Theme = Themes.getOrNull(findViewById<Spinner>(R.id.ThemePick).selectedItemPosition) ?: return@setOnClickListener
            if (Theme.BuiltIn) {
                return@setOnClickListener
            }
            AlertDialog.Builder(this)
                .setMessage(Lang.T(this, "DeleteTheme") + ": " + Theme.Name + "?")
                .setPositiveButton(Lang.T(this, "DeleteTheme")) { _, _ ->
                    ThemeStore.DeleteCustom(this, Theme.Id)
                    FillThemes()
                    ThemeApply.PaintActivity(this)
                }
                .setNegativeButton(Lang.T(this, "Cancel"), null)
                .show()
        }
    }

    override fun onPause() {
        super.onPause()
        AppPrefs.SetMaxProfilesPerVpn(this, findViewById<EditText>(R.id.MaxPerVpn).text.toString().toIntOrNull() ?: 3)
        AppPrefs.SetSafeStopMinutes(this, findViewById<EditText>(R.id.SafeStopMinutes).text.toString().toIntOrNull() ?: 30)
    }

    override fun onResume() {
        super.onResume()
        FillThemes()
        ThemeApply.PaintActivity(this)
        window.decorView.setBackgroundColor(ThemeStore.Active(this).Background)
    }

    private fun FillThemes() {
        Themes = ThemeStore.ListAll(this)
        val Pick = findViewById<Spinner>(R.id.ThemePick)
        Pick.adapter = ArrayAdapter(this, R.layout.account_row, Themes.map { Theme -> Theme.Name })
        val Index = Themes.indexOfFirst { Theme -> Theme.Id == AppPrefs.ThemeId(this) }
        UserPick = false
        if (Index >= 0) {
            Pick.setSelection(Index)
        }
        Pick.onItemSelectedListener = object : AdapterView.OnItemSelectedListener {
            override fun onItemSelected(Parent: AdapterView<*>?, Row: View?, Position: Int, Id: Long) {
                val Theme = Themes.getOrNull(Position) ?: return
                if (Theme.Id == AppPrefs.ThemeId(this@ActivitySettings)) {
                    return
                }
                AppPrefs.SetThemeId(this@ActivitySettings, Theme.Id)
                ThemeApply.PaintActivity(this@ActivitySettings)
                window.decorView.setBackgroundColor(Theme.Background)
            }

            override fun onNothingSelected(Parent: AdapterView<*>?) {
            }
        }
        findViewById<Button>(R.id.DeleteTheme).isEnabled =
            Themes.getOrNull(Pick.selectedItemPosition)?.BuiltIn == false
    }
}
