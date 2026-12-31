package wtf.rove.androve

import android.graphics.Color
import android.os.Bundle
import android.view.View
import android.widget.Button
import android.widget.EditText
import android.widget.SeekBar
import android.widget.TextView
import androidx.appcompat.app.AppCompatActivity
import java.util.UUID

class ActivityThemeEditor : AppCompatActivity() {
    private lateinit var Draft: AppTheme
    private var Editing: String = ""

    override fun attachBaseContext(NewBase: android.content.Context) {
        super.attachBaseContext(Lang.ApplyLocale(NewBase))
    }

    override fun onCreate(Saved: Bundle?) {
        super.onCreate(Saved)
        setContentView(R.layout.activity_theme_editor)
        Editing = intent.getStringExtra(ExtraId).orEmpty()
        Draft = if (Editing.isEmpty()) {
            ThemeStore.Active(this).copy(
                Id = UUID.randomUUID().toString(),
                Name = Lang.T(this, "NewTheme"),
                BuiltIn = false,
            )
        } else {
            val Found = ThemeStore.Find(this, Editing)
            if (Found.BuiltIn) {
                Found.copy(Id = UUID.randomUUID().toString(), Name = Found.Name + " copy", BuiltIn = false)
            } else {
                Found
            }
        }
        findViewById<EditText>(R.id.ThemeNameField).setText(Draft.Name)
        findViewById<Button>(R.id.SaveTheme).text = Lang.T(this, "Save")
        findViewById<Button>(R.id.CancelTheme).text = Lang.T(this, "Cancel")
        BindRow(R.id.ColorBackground, R.id.LabelBackground, R.id.SwatchBackground, "Background", Draft.Background) {
            Draft = Draft.copy(Background = it)
        }
        BindRow(R.id.ColorSurface, R.id.LabelSurface, R.id.SwatchSurface, "Surface", Draft.Surface) {
            Draft = Draft.copy(Surface = it)
        }
        BindRow(R.id.ColorCard, R.id.LabelCard, R.id.SwatchCard, "Card", Draft.Card) {
            Draft = Draft.copy(Card = it)
        }
        BindRow(R.id.ColorPrimary, R.id.LabelPrimary, R.id.SwatchPrimary, "Primary", Draft.Primary) {
            Draft = Draft.copy(Primary = it)
        }
        BindRow(R.id.ColorSecondary, R.id.LabelSecondary, R.id.SwatchSecondary, "Secondary", Draft.Secondary) {
            Draft = Draft.copy(Secondary = it)
        }
        BindRow(R.id.ColorText, R.id.LabelText, R.id.SwatchText, "Text", Draft.Text) {
            Draft = Draft.copy(Text = it)
        }
        BindRow(R.id.ColorMuted, R.id.LabelMuted, R.id.SwatchMuted, "Muted", Draft.Muted) {
            Draft = Draft.copy(Muted = it)
        }
        BindRow(R.id.ColorDanger, R.id.LabelDanger, R.id.SwatchDanger, "Danger", Draft.Danger) {
            Draft = Draft.copy(Danger = it)
        }
        BindRow(R.id.ColorAccent, R.id.LabelAccent, R.id.SwatchAccent, "Accent", Draft.Accent) {
            Draft = Draft.copy(Accent = it)
        }
        findViewById<Button>(R.id.SaveTheme).setOnClickListener {
            val Name = findViewById<EditText>(R.id.ThemeNameField).text.toString().trim().ifBlank { "Theme" }
            ThemeStore.SaveCustom(this, Draft.copy(Name = Name, BuiltIn = false))
            AppPrefs.SetThemeId(this, Draft.Id)
            finish()
        }
        findViewById<Button>(R.id.CancelTheme).setOnClickListener { finish() }
        window.decorView.setBackgroundColor(ThemeStore.Active(this).Background)
    }

    private fun BindRow(
        HexId: Int,
        LabelId: Int,
        SwatchId: Int,
        Key: String,
        Start: Int,
        OnChange: (Int) -> Unit,
    ) {
        findViewById<TextView>(LabelId).text = Lang.T(this, Key)
        val Field = findViewById<EditText>(HexId)
        val Swatch = findViewById<View>(SwatchId)
        Field.setText(ThemeStore.Hex(Start))
        Swatch.setBackgroundColor(Start)
        Field.setOnFocusChangeListener { _, HasFocus ->
            if (HasFocus) {
                return@setOnFocusChangeListener
            }
            val ColorValue = ThemeStore.ParseHex(Field.text.toString(), Start)
            Field.setText(ThemeStore.Hex(ColorValue))
            Swatch.setBackgroundColor(ColorValue)
            OnChange(ColorValue)
        }
        Swatch.setOnClickListener {
            ShowPicker(ThemeStore.ParseHex(Field.text.toString(), Start)) { ColorValue ->
                Field.setText(ThemeStore.Hex(ColorValue))
                Swatch.setBackgroundColor(ColorValue)
                OnChange(ColorValue)
            }
        }
    }

    private fun ShowPicker(Start: Int, OnPick: (Int) -> Unit) {
        val Density = resources.displayMetrics.density
        val Root = android.widget.LinearLayout(this).apply {
            orientation = android.widget.LinearLayout.VERTICAL
            setPadding((16 * Density).toInt(), (12 * Density).toInt(), (16 * Density).toInt(), (12 * Density).toInt())
        }
        val Preview = View(this).apply {
            layoutParams = android.widget.LinearLayout.LayoutParams(
                android.widget.LinearLayout.LayoutParams.MATCH_PARENT,
                (48 * Density).toInt(),
            )
            setBackgroundColor(Start)
        }
        Root.addView(Preview)
        val Hsv = FloatArray(3)
        Color.colorToHSV(Start, Hsv)
        fun Bar(Label: String, Max: Int, Value: Int, Listener: (Int) -> Unit): SeekBar {
            val Title = TextView(this).apply {
                text = Label
                setTextColor(ThemeStore.Active(this@ActivityThemeEditor).Text)
            }
            Root.addView(Title)
            val Bar = SeekBar(this).apply {
                max = Max
                progress = Value
                setOnSeekBarChangeListener(object : SeekBar.OnSeekBarChangeListener {
                    override fun onProgressChanged(Seek: SeekBar?, Progress: Int, FromUser: Boolean) {
                        Listener(Progress)
                    }

                    override fun onStartTrackingTouch(Seek: SeekBar?) {
                    }

                    override fun onStopTrackingTouch(Seek: SeekBar?) {
                    }
                })
            }
            Root.addView(Bar)
            return Bar
        }
        var Hue = Hsv[0]
        var Sat = Hsv[1]
        var Val = Hsv[2]
        fun Push() {
            val ColorValue = Color.HSVToColor(floatArrayOf(Hue, Sat, Val))
            Preview.setBackgroundColor(ColorValue)
        }
        Bar("H ${Hue.toInt()}", 360, Hue.toInt()) { Progress ->
            Hue = Progress.toFloat()
            Push()
        }
        Bar("S ${(Sat * 100).toInt()}", 100, (Sat * 100).toInt()) { Progress ->
            Sat = Progress / 100f
            Push()
        }
        Bar("V ${(Val * 100).toInt()}", 100, (Val * 100).toInt()) { Progress ->
            Val = Progress / 100f
            Push()
        }
        androidx.appcompat.app.AlertDialog.Builder(this)
            .setTitle(Lang.T(this, "PickColor"))
            .setView(Root)
            .setPositiveButton(Lang.T(this, "Save")) { _, _ ->
                OnPick(Color.HSVToColor(floatArrayOf(Hue, Sat, Val)))
            }
            .setNegativeButton(Lang.T(this, "Cancel"), null)
            .show()
    }

    companion object {
        const val ExtraId = "ThemeId"
    }
}
