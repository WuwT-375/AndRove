package wtf.rove.androve

import android.content.Context
import android.content.SharedPreferences
import java.util.Locale

/**
 * App-wide preferences: language, notifications, default place, active theme.
 * UpperCamelCase for new identifiers per project style.
 */
object AppPrefs {
    private const val Name = "AndRovePrefs"
    private const val KeyLanguage = "Language"
    private const val KeyNotifications = "Notifications"
    private const val KeyThemeId = "ThemeId"
    private const val KeyPlaceId = "HomePlaceId"
    private const val KeyJobId = "HomeJobId"
    private const val KeyPrivateLink = "HomePrivateLink"
    private const val KeySeconds = "HomeSeconds"

    private fun Store(Context: Context): SharedPreferences {
        return Context.applicationContext.getSharedPreferences(Name, Context.MODE_PRIVATE)
    }

    fun Language(Context: Context): String {
        return Store(Context).getString(KeyLanguage, "system") ?: "system"
    }

    fun SetLanguage(Context: Context, Code: String) {
        Store(Context).edit().putString(KeyLanguage, Code).apply()
    }

    fun NotificationsOn(Context: Context): Boolean {
        return Store(Context).getBoolean(KeyNotifications, true)
    }

    fun SetNotificationsOn(Context: Context, On: Boolean) {
        Store(Context).edit().putBoolean(KeyNotifications, On).apply()
    }

    fun ThemeId(Context: Context): String {
        return Store(Context).getString(KeyThemeId, ThemeStore.DefaultId) ?: ThemeStore.DefaultId
    }

    fun SetThemeId(Context: Context, Id: String) {
        Store(Context).edit().putString(KeyThemeId, Id).apply()
    }

    fun HomePlaceId(Context: Context): Long {
        return Store(Context).getLong(KeyPlaceId, 0L)
    }

    fun HomeJobId(Context: Context): String {
        return Store(Context).getString(KeyJobId, "") ?: ""
    }

    fun HomePrivateLink(Context: Context): String {
        return Store(Context).getString(KeyPrivateLink, "") ?: ""
    }

    fun HomeSeconds(Context: Context): Int {
        return Store(Context).getInt(KeySeconds, 3600)
    }

    fun SetHomeLaunch(Context: Context, PlaceId: Long, JobId: String, PrivateLink: String, Seconds: Int) {
        Store(Context).edit()
            .putLong(KeyPlaceId, PlaceId)
            .putString(KeyJobId, JobId)
            .putString(KeyPrivateLink, PrivateLink)
            .putInt(KeySeconds, Seconds.coerceIn(1, 2592000))
            .apply()
    }

    fun ResolvedLocale(Context: Context): Locale {
        val Code = Language(Context)
        return when (Code) {
            "ru" -> Locale("ru")
            "en" -> Locale.ENGLISH
            else -> {
                val Device = Context.resources.configuration.locales[0]
                if (Device.language.startsWith("ru")) Locale("ru") else Locale.ENGLISH
            }
        }
    }
}
