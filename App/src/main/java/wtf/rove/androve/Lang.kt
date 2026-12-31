package wtf.rove.androve

import android.content.Context
import java.util.Locale

/**
 * In-app strings for English and Russian. Default follows the device language
 * unless the user picks one in Settings.
 */
object Lang {
    fun T(Context: Context, Key: String): String {
        val Code = AppPrefs.ResolvedLocale(Context).language
        val Table = if (Code.startsWith("ru")) Ru else En
        return Table[Key] ?: En[Key] ?: Key
    }

    fun ApplyLocale(Context: Context): Context {
        val Locale = AppPrefs.ResolvedLocale(Context)
        val Config = Context.resources.configuration
        Config.setLocale(Locale)
        return Context.createConfigurationContext(Config)
    }

    private val En = mapOf(
        "AppName" to "AndRove",
        "TabProfiles" to "Home",
        "TabScripts" to "Scripts",
        "TabPreview" to "Preview",
        "TabSettings" to "Settings",
        "ProfilesTitle" to "Profiles",
        "ProfilesHint" to "Pick a place below, then start any profile. Long-press a row to edit. Several accounts can stay in a game at once.",
        "PlaceId" to "Place ID",
        "JobId" to "Job ID (optional)",
        "PrivateLink" to "Private link (optional)",
        "Seconds" to "Session seconds",
        "StartAll" to "Start all",
        "StopAll" to "Stop all",
        "NewAccount" to "New account",
        "SavePlace" to "Save place",
        "ScriptsTitle" to "Scripts",
        "PreviewTitle" to "Preview",
        "PreviewHint" to "Every profile with Physics on steps headless. Start draws one of them; Stop only flips Headless on that same engine.",
        "Start" to "Start",
        "Stop" to "Stop",
        "FullScreen" to "Full screen",
        "ExitFull" to "Exit full screen",
        "RenderingOff" to "Rendering is off. Profiles with Physics on keep stepping headless.",
        "SettingsTitle" to "Settings",
        "Language" to "Language",
        "LanguageSystem" to "System default",
        "LanguageEn" to "English",
        "LanguageRu" to "Русский",
        "Notifications" to "Session notifications",
        "NotificationsHint" to "Foreground notification while profiles run. With root, Android kill-protection can replace a loud notification.",
        "Theme" to "Theme",
        "NewTheme" to "New theme",
        "EditTheme" to "Edit theme",
        "DeleteTheme" to "Delete theme",
        "ThemeName" to "Theme name",
        "Save" to "Save",
        "Cancel" to "Cancel",
        "Background" to "Background",
        "Surface" to "Surface",
        "Card" to "Card",
        "Primary" to "Primary",
        "Secondary" to "Secondary",
        "Text" to "Text",
        "Muted" to "Muted text",
        "Danger" to "Danger",
        "Accent" to "Accent",
        "PickColor" to "Pick color",
        "RootFound" to "Root detected — soft keep-alive is available",
        "RootMissing" to "No root — notifications keep the process alive",
        "JoinFirst" to "Join a profile first",
        "NoRunning" to "No running profile",
        "PhysicsOn" to "physics",
        "PhysicsOff" to "no physics",
        "Direct" to "direct",
        "CookieOk" to "cookie stored",
        "CookieMissing" to "no cookie",
    )

    private val Ru = mapOf(
        "AppName" to "AndRove",
        "TabProfiles" to "Главная",
        "TabScripts" to "Скрипты",
        "TabPreview" to "Предпросмотр",
        "TabSettings" to "Настройки",
        "ProfilesTitle" to "Профили",
        "ProfilesHint" to "Укажите плейс ниже и запустите профили. Долгое нажатие — правка. Несколько аккаунтов могут быть в игре одновременно.",
        "PlaceId" to "Place ID",
        "JobId" to "Job ID (необязательно)",
        "PrivateLink" to "Приватная ссылка (необязательно)",
        "Seconds" to "Секунды сессии",
        "StartAll" to "Старт всем",
        "StopAll" to "Стоп всем",
        "NewAccount" to "Новый аккаунт",
        "SavePlace" to "Сохранить плейс",
        "ScriptsTitle" to "Скрипты",
        "PreviewTitle" to "Предпросмотр",
        "PreviewHint" to "Каждый профиль с Physics шагает без картинки. Start рисует один; Stop только переключает Headless у того же движка.",
        "Start" to "Старт",
        "Stop" to "Стоп",
        "FullScreen" to "На весь экран",
        "ExitFull" to "Выйти",
        "RenderingOff" to "Рендер выключен. Профили с Physics продолжают считать headless.",
        "SettingsTitle" to "Настройки",
        "Language" to "Язык",
        "LanguageSystem" to "Как на устройстве",
        "LanguageEn" to "English",
        "LanguageRu" to "Русский",
        "Notifications" to "Уведомления сессии",
        "NotificationsHint" to "Уведомление, пока работают профили. С root можно мягко защитить процесс вместо шумного уведомления.",
        "Theme" to "Тема",
        "NewTheme" to "Новая тема",
        "EditTheme" to "Изменить тему",
        "DeleteTheme" to "Удалить тему",
        "ThemeName" to "Название темы",
        "Save" to "Сохранить",
        "Cancel" to "Отмена",
        "Background" to "Фон",
        "Surface" to "Поверхность",
        "Card" to "Карточка",
        "Primary" to "Основной",
        "Secondary" to "Вторичный",
        "Text" to "Текст",
        "Muted" to "Приглушённый",
        "Danger" to "Опасность",
        "Accent" to "Акцент",
        "PickColor" to "Выбор цвета",
        "RootFound" to "Root найден — доступна мягкая защита процесса",
        "RootMissing" to "Root нет — процесс держит уведомление",
        "JoinFirst" to "Сначала зайдите профилем",
        "NoRunning" to "Нет запущенных профилей",
        "PhysicsOn" to "физика",
        "PhysicsOff" to "без физики",
        "Direct" to "напрямую",
        "CookieOk" to "cookie сохранён",
        "CookieMissing" to "нет cookie",
    )
}
