package frozen.sample

import android.app.Activity
import android.os.Bundle
import android.view.WindowManager
import android.widget.Toast
import frozen.engine.Color3
import frozen.engine.Engine
import frozen.engine.FrozenView
import frozen.engine.Mode
import frozen.engine.Node
import frozen.engine.UDim2

class MainActivity : Activity() { // Всё приложение: экран с движком, файлы из assets и мир, описанный на Luau
    private lateinit var View: FrozenView

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        window.addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)
        val Server = intent.getStringExtra("Server") // Сетевая игра: adb shell am start -n frozen.sample/.MainActivity --es Server 192.168.0.5, а на компьютере - FrozenServer
        View = if (Server == null) FrozenView(this) { Core -> Start(Core) } else FrozenView(this, Mode.Client) { Core -> Visit(Core, Server) }
        setContentView(View)
    }

    private fun Prepare(Core: Engine) { // Поток рисования, движок только что создан
        Core.OnRequest = { Name -> runCatching { assets.open(Name).readBytes() }.getOrNull()?.let { File -> View.Post { it.Provide(Name, File) } } }
        Core.Quality(FrameBudget = 18f) // Если телефон не успевает, разрешение мира само немного снизится
    }

    private fun Visit(Core: Engine, Server: String) { // Мир и скрипты придут с сервера
        Prepare(Core)
        Core.OnJoined = { Ok, Why -> if (Ok) Stats(Core, Core.LocalPlayer!!.Find("PlayerGui")!!) else runOnUiThread { Toast.makeText(this, "Сервер не пустил: $Why", Toast.LENGTH_LONG).show() } }
        Core.Dial(Server, 7777, "Игрок", System.currentTimeMillis().toDouble())
    }

    private fun Start(Core: Engine) {
        Prepare(Core)
        Core.Run(assets.open("World.luau").reader().readText(), "World")
        Core.Service("StarterPlayer")!!.Add("LocalScript", "Source" to assets.open("Interface.luau").reader().readText())
        Stats(Core, Core.Join(1.0, "Игрок")!!.Find("PlayerGui")!!)
    }

    private fun Stats(Core: Engine, Screen: Node) { // Интерфейс можно делать и из Kotlin: строка с расходом ресурсов
        val Line = Screen.Add("ScreenGui").Add("TextLabel", "Position" to UDim2(0f, 12f, 1f, -30f), "Size" to UDim2(0f, 420f, 0f, 22f), "BackgroundTransparency" to 1, "TextColor3" to Color3(1f, 1f, 1f), "TextSize" to 13, "TextXAlignment" to "Left")
        var Time = 0.0; var Frames = 0
        Core.Service("RunService")!!.On("Heartbeat") { Args -> Time += Args[0] as Double; ++Frames; if (Time > .5) { val R = Core.Report(); Line["Text"] = "%.0f к/с · физика %.1f мс · кадр %.1f мс · вызовов %d · частей %d из %d · память %d МБ".format(Frames / Time, R.PhysicsMs, R.RenderMs, R.Draws, R.PartsShown, R.Parts, (R.WorldBytes + R.TerrainBytes + R.SurfaceBytes + R.ObjectBytes + R.ScriptBytes + R.ContentBytes) shr 20); Time = 0.0; Frames = 0 } }
    }

    override fun onPause() { super.onPause(); View.Pause() }
    override fun onResume() { super.onResume(); View.Resume() }
    override fun onDestroy() { View.Close(); super.onDestroy() }
}
