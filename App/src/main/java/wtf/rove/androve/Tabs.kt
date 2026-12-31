package wtf.rove.androve

import android.content.Intent
import android.widget.Button
import androidx.appcompat.app.AppCompatActivity

object Tabs {
    fun Bind(Activity: AppCompatActivity) {
        val Home = Activity.findViewById<Button>(R.id.TabHome) ?: return
        val Scripts = Activity.findViewById<Button>(R.id.TabScripts) ?: return
        val Preview = Activity.findViewById<Button>(R.id.TabPreview) ?: return
        val Settings = Activity.findViewById<Button>(R.id.TabSettings)
        Home.text = Lang.T(Activity, "TabProfiles")
        Scripts.text = Lang.T(Activity, "TabScripts")
        Preview.text = Lang.T(Activity, "TabPreview")
        Settings?.text = Lang.T(Activity, "TabSettings")
        Home.isEnabled = Activity !is ActivityAccounts
        Scripts.isEnabled = Activity !is ActivityScripts
        Preview.isEnabled = Activity !is ActivityPreview
        Settings?.isEnabled = Activity !is ActivitySettings
        val Theme = ThemeStore.Active(Activity)
        listOf(Home, Scripts, Preview, Settings).forEach { Button ->
            if (Button == null) return@forEach
            Button.setTextColor(Theme.Text)
            Button.setBackgroundColor(if (Button.isEnabled) Theme.Secondary else Theme.Primary)
        }
        Home.setOnClickListener {
            if (Activity is ActivityAccounts) return@setOnClickListener
            Activity.startActivity(
                Intent(Activity, ActivityAccounts::class.java).addFlags(Intent.FLAG_ACTIVITY_REORDER_TO_FRONT),
            )
        }
        Scripts.setOnClickListener {
            if (Activity is ActivityScripts) return@setOnClickListener
            Activity.startActivity(
                Intent(Activity, ActivityScripts::class.java).addFlags(Intent.FLAG_ACTIVITY_REORDER_TO_FRONT),
            )
        }
        Preview.setOnClickListener {
            if (Activity is ActivityPreview) return@setOnClickListener
            Activity.startActivity(
                Intent(Activity, ActivityPreview::class.java).addFlags(Intent.FLAG_ACTIVITY_REORDER_TO_FRONT),
            )
        }
        Settings?.setOnClickListener {
            if (Activity is ActivitySettings) return@setOnClickListener
            Activity.startActivity(
                Intent(Activity, ActivitySettings::class.java).addFlags(Intent.FLAG_ACTIVITY_REORDER_TO_FRONT),
            )
        }
    }
}
