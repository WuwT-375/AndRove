package frozen.engine

import java.util.concurrent.LinkedBlockingQueue
import java.util.concurrent.TimeUnit

/** Движок без экрана: свой поток считает мир Rate раз в секунду. Годится для сервера на телефоне, ботов и расчётов в фоне. Всё, что касается движка, передавайте через Post */
class FrozenHeadless(private val Mode: Mode = frozen.engine.Mode.Server, private val Rate: Int = 60, private val Ready: (Engine) -> Unit) : AutoCloseable {
    private val Queue = LinkedBlockingQueue<(Engine) -> Unit>()
    @Volatile private var Running = true
    @Volatile private var Paused = false
    private val Loop = Thread({ Work() }, "FrozenHeadless").also { it.start() }

    fun Post(Do: (Engine) -> Unit) { Queue.add(Do) }
    fun Pause() { Paused = true }
    fun Resume() { Paused = false }
    override fun close() { Running = false; Post {}; if (Thread.currentThread() !== Loop) Loop.join() } // Движок закрывается в своём потоке

    private fun Work() {
        Engine(Mode, true).use { E ->
            Ready(E)
            val Pace = 1_000_000_000L / Rate.coerceIn(1, 1000); var Last = System.nanoTime(); var Next = Last
            while (Running) {
                while (true) (Queue.poll() ?: break)(E)
                val Now = System.nanoTime(); val Dt = ((Now - Last) / 1e9f).coerceIn(0f, .25f); Last = Now
                if (!Paused) E.Step(Dt)
                Next = maxOf(Next + Pace, System.nanoTime() - Pace)
                while (Running) { val Wait = Next - System.nanoTime(); if (Wait <= 0) break; (Queue.poll(Wait, TimeUnit.NANOSECONDS) ?: break)(E) } // Ждём шага, а просьбы выполняем сразу
            }
        }
    }
}
