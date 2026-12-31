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
 * Keeps joined clients alive when the screen is off.
 * Notification can be silenced in Settings; with root, oom_score_adj is softened instead.
 */
class ServiceSession : Service() {
    override fun onBind(Intent: Intent?): IBinder? = null

    override fun onStartCommand(Intent: Intent?, Flags: Int, StartId: Int): Int {
        val Label = Intent?.getStringExtra(ExtraLabel) ?: "AndRove"
        val Show = AppPrefs.NotificationsOn(this)
        if (!Show && RootKeepAlive.HasRoot()) {
            RootKeepAlive.SoftProtect()
        }
        val ChannelId = if (Show) "AndRoveSession" else "AndRoveSessionQuiet"
        val Manager = getSystemService(NotificationManager::class.java)
        if (Build.VERSION.SDK_INT >= 26) {
            val Importance = if (Show) NotificationManager.IMPORTANCE_LOW else NotificationManager.IMPORTANCE_MIN
            val Channel = NotificationChannel(ChannelId, if (Show) "Game session" else "Background session", Importance)
            Channel.setShowBadge(false)
            if (!Show) {
                Channel.setSound(null, null)
            }
            Manager.createNotificationChannel(Channel)
        }
        val Open = PendingIntent.getActivity(
            this,
            0,
            Intent(this, ActivityAccounts::class.java),
            PendingIntent.FLAG_IMMUTABLE,
        )
        val Text = if (Show) {
            Label
        } else if (RootKeepAlive.HasRoot()) {
            "Running (root keep-alive)"
        } else {
            "Running in background"
        }
        val Notice: Notification = NotificationCompat.Builder(this, ChannelId)
            .setSmallIcon(android.R.drawable.stat_sys_download_done)
            .setContentTitle("AndRove")
            .setContentText(Text)
            .setContentIntent(Open)
            .setOngoing(true)
            .setSilent(!Show)
            .setPriority(if (Show) NotificationCompat.PRIORITY_LOW else NotificationCompat.PRIORITY_MIN)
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
