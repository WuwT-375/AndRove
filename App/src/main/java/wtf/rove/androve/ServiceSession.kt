package wtf.rove.androve

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.content.Context
import android.content.Intent
import android.os.Build
import android.os.IBinder
import androidx.core.app.NotificationCompat

/**
 * Keeps joined clients alive when the screen is off. The process itself is
 * the Rove worker; this service only holds the Android process in the foreground.
 */
class ServiceSession : Service() {
    override fun onBind(Intent: Intent?): IBinder? = null

    override fun onStartCommand(Intent: Intent?, Flags: Int, StartId: Int): Int {
        val Label = Intent?.getStringExtra(ExtraLabel) ?: "AndRove"
        val ChannelId = "AndRoveSession"
        val Manager = getSystemService(NotificationManager::class.java)
        if (Build.VERSION.SDK_INT >= 26) {
            val Channel = NotificationChannel(ChannelId, "Game session", NotificationManager.IMPORTANCE_LOW)
            Manager.createNotificationChannel(Channel)
        }
        val Open = PendingIntent.getActivity(
            this,
            0,
            Intent(this, ActivityAccounts::class.java),
            PendingIntent.FLAG_IMMUTABLE,
        )
        val Notice: Notification = NotificationCompat.Builder(this, ChannelId)
            .setSmallIcon(android.R.drawable.stat_sys_download_done)
            .setContentTitle("AndRove")
            .setContentText(Label)
            .setContentIntent(Open)
            .setOngoing(true)
            .build()
        startForeground(1, Notice)
        return START_STICKY
    }

    companion object {
        const val ExtraLabel = "Label"

        fun Start(Context: Context, Label: String) {
            val Intent = Intent(Context, ServiceSession::class.java).putExtra(ExtraLabel, Label)
            if (Build.VERSION.SDK_INT >= 26) {
                Context.startForegroundService(Intent)
            } else {
                Context.startService(Intent)
            }
        }

        fun Stop(Context: Context) {
            Context.stopService(Intent(Context, ServiceSession::class.java))
        }
    }
}
