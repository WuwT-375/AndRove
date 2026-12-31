package wtf.rove.androve

import android.content.Context
import android.graphics.Color
import org.json.JSONArray
import org.json.JSONObject
import java.io.File

data class AppTheme(
    val Id: String,
    val Name: String,
    val Background: Int,
    val Surface: Int,
    val Card: Int,
    val Primary: Int,
    val Secondary: Int,
    val Text: Int,
    val Muted: Int,
    val Danger: Int,
    val Accent: Int,
    val BuiltIn: Boolean = false,
)

object ThemeStore {
    const val DefaultId = "default_dark"
    private const val FileName = "themes.json"

    private val BuiltIn = listOf(
        AppTheme(
            Id = DefaultId,
            Name = "Midnight",
            Background = Color.parseColor("#0B0A12"),
            Surface = Color.parseColor("#151322"),
            Card = Color.parseColor("#1C1A2E"),
            Primary = Color.parseColor("#7C6BF2"),
            Secondary = Color.parseColor("#2A2448"),
            Text = Color.parseColor("#F4F1FF"),
            Muted = Color.parseColor("#9B93C2"),
            Danger = Color.parseColor("#E85D6C"),
            Accent = Color.parseColor("#4ADE80"),
            BuiltIn = true,
        ),
        AppTheme(
            Id = "ocean",
            Name = "Ocean",
            Background = Color.parseColor("#07131F"),
            Surface = Color.parseColor("#0D1F33"),
            Card = Color.parseColor("#12304A"),
            Primary = Color.parseColor("#38BDF8"),
            Secondary = Color.parseColor("#1E3A5F"),
            Text = Color.parseColor("#E0F2FE"),
            Muted = Color.parseColor("#7DA4C4"),
            Danger = Color.parseColor("#F87171"),
            Accent = Color.parseColor("#34D399"),
            BuiltIn = true,
        ),
        AppTheme(
            Id = "ember",
            Name = "Ember",
            Background = Color.parseColor("#140C0A"),
            Surface = Color.parseColor("#221510"),
            Card = Color.parseColor("#2E1C15"),
            Primary = Color.parseColor("#F97316"),
            Secondary = Color.parseColor("#4A2C1A"),
            Text = Color.parseColor("#FFF7ED"),
            Muted = Color.parseColor("#C4A484"),
            Danger = Color.parseColor("#EF4444"),
            Accent = Color.parseColor("#FBBF24"),
            BuiltIn = true,
        ),
        AppTheme(
            Id = "light",
            Name = "Daylight",
            Background = Color.parseColor("#F4F6FB"),
            Surface = Color.parseColor("#FFFFFF"),
            Card = Color.parseColor("#EEF1F8"),
            Primary = Color.parseColor("#5B4DE0"),
            Secondary = Color.parseColor("#D8D4F5"),
            Text = Color.parseColor("#1A1630"),
            Muted = Color.parseColor("#6B6688"),
            Danger = Color.parseColor("#DC2626"),
            Accent = Color.parseColor("#059669"),
            BuiltIn = true,
        ),
    )

    private fun FileOf(Context: Context): File {
        return File(Context.applicationContext.filesDir, FileName)
    }

    fun ListAll(Context: Context): List<AppTheme> {
        val Custom = LoadCustom(Context)
        return BuiltIn + Custom
    }

    fun Find(Context: Context, Id: String): AppTheme {
        return ListAll(Context).firstOrNull { Theme -> Theme.Id == Id } ?: BuiltIn.first()
    }

    fun Active(Context: Context): AppTheme {
        return Find(Context, AppPrefs.ThemeId(Context))
    }

    fun SaveCustom(Context: Context, Theme: AppTheme) {
        val All = LoadCustom(Context).filter { Item -> Item.Id != Theme.Id }.toMutableList()
        All.add(Theme.copy(BuiltIn = false))
        WriteCustom(Context, All)
    }

    fun DeleteCustom(Context: Context, Id: String) {
        WriteCustom(Context, LoadCustom(Context).filter { Item -> Item.Id != Id })
        if (AppPrefs.ThemeId(Context) == Id) {
            AppPrefs.SetThemeId(Context, DefaultId)
        }
    }

    private fun LoadCustom(Context: Context): List<AppTheme> {
        val File = FileOf(Context)
        if (!File.isFile) {
            return emptyList()
        }
        return try {
            val Array = JSONArray(File.readText())
            val Out = ArrayList<AppTheme>()
            for (Index in 0 until Array.length()) {
                val Object = Array.optJSONObject(Index) ?: continue
                Out.add(FromJson(Object))
            }
            Out
        } catch (Ignored: Exception) {
            emptyList()
        }
    }

    private fun WriteCustom(Context: Context, Themes: List<AppTheme>) {
        val Array = JSONArray()
        for (Theme in Themes) {
            Array.put(ToJson(Theme))
        }
        FileOf(Context).writeText(Array.toString())
    }

    fun ToJson(Theme: AppTheme): JSONObject {
        return JSONObject()
            .put("id", Theme.Id)
            .put("name", Theme.Name)
            .put("background", Theme.Background)
            .put("surface", Theme.Surface)
            .put("card", Theme.Card)
            .put("primary", Theme.Primary)
            .put("secondary", Theme.Secondary)
            .put("text", Theme.Text)
            .put("muted", Theme.Muted)
            .put("danger", Theme.Danger)
            .put("accent", Theme.Accent)
    }

    fun FromJson(Object: JSONObject): AppTheme {
        return AppTheme(
            Id = Object.optString("id"),
            Name = Object.optString("name", "Theme"),
            Background = Object.optInt("background", Color.BLACK),
            Surface = Object.optInt("surface", Color.DKGRAY),
            Card = Object.optInt("card", Color.GRAY),
            Primary = Object.optInt("primary", Color.BLUE),
            Secondary = Object.optInt("secondary", Color.DKGRAY),
            Text = Object.optInt("text", Color.WHITE),
            Muted = Object.optInt("muted", Color.LTGRAY),
            Danger = Object.optInt("danger", Color.RED),
            Accent = Object.optInt("accent", Color.GREEN),
            BuiltIn = false,
        )
    }

    fun Hex(ColorValue: Int): String {
        return String.format("#%06X", 0xFFFFFF and ColorValue)
    }

    fun ParseHex(Text: String, Fallback: Int): Int {
        val Clean = Text.trim().removePrefix("#")
        return try {
            when (Clean.length) {
                6 -> Color.parseColor("#$Clean")
                8 -> Color.parseColor("#$Clean")
                else -> Fallback
            }
        } catch (Ignored: Exception) {
            Fallback
        }
    }
}
