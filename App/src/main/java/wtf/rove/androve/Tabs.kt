package wtf.rove.androve

import android.content.Intent
import android.widget.Button
import androidx.appcompat.app.AppCompatActivity

object Tabs {
    fun Bind(Activity: AppCompatActivity) {
        val Home = Activity.findViewById<Button>(R.id.TabHome) ?: return
        val Scripts = Activity.findViewById<Button>(R.id.TabScripts) ?: return
        val Preview = Activity.findViewById<Button>(R.id.TabPreview) ?: return
        Home.isEnabled = Activity !is ActivityAccounts
        Scripts.isEnabled = Activity !is ActivityScripts
        Preview.isEnabled = Activity !is ActivityPreview
        Home.setOnClickListener {
            if (Activity is ActivityAccounts) {
                return@setOnClickListener
            }
            Activity.startActivity(
                Intent(Activity, ActivityAccounts::class.java).addFlags(Intent.FLAG_ACTIVITY_REORDER_TO_FRONT),
            )
        }
        Scripts.setOnClickListener {
            if (Activity is ActivityScripts) {
                return@setOnClickListener
            }
            Activity.startActivity(
                Intent(Activity, ActivityScripts::class.java).addFlags(Intent.FLAG_ACTIVITY_REORDER_TO_FRONT),
            )
        }
        Preview.setOnClickListener {
            if (Activity is ActivityPreview) {
                return@setOnClickListener
            }
            Activity.startActivity(
                Intent(Activity, ActivityPreview::class.java).addFlags(Intent.FLAG_ACTIVITY_REORDER_TO_FRONT),
            )
        }
    }
}
