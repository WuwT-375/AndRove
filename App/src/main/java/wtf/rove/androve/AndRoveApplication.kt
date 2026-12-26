package wtf.rove.androve

import android.app.Application

class AndRoveApplication : Application() {
    override fun onCreate() {
        super.onCreate()
        AccountVault.Open(this)
        ScriptStore.Open(this)
    }
}
