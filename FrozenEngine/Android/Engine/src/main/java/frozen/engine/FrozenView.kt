package frozen.engine

import android.content.Context
import android.graphics.BitmapFactory
import android.opengl.EGL14
import android.opengl.EGLConfig
import android.opengl.EGLContext
import android.opengl.EGLDisplay
import android.opengl.EGLSurface
import android.text.InputType
import android.view.KeyEvent
import android.view.MotionEvent
import android.view.SurfaceHolder
import android.view.SurfaceView
import android.view.inputmethod.BaseInputConnection
import android.view.inputmethod.EditorInfo
import android.view.inputmethod.InputConnection
import android.view.inputmethod.InputMethodManager
import java.util.concurrent.ConcurrentLinkedQueue

internal object Pictures { // JPEG и WebP раскрывает система
    @JvmStatic fun Decode(Data: ByteArray): IntArray? {
        val Size = BitmapFactory.Options().apply { inJustDecodeBounds = true }; BitmapFactory.decodeByteArray(Data, 0, Data.size, Size); if (Size.outWidth <= 0) return null
        var Less = 1; while (maxOf(Size.outWidth, Size.outHeight) / Less > 1024) Less *= 2
        val B = BitmapFactory.decodeByteArray(Data, 0, Data.size, BitmapFactory.Options().apply { inSampleSize = Less }) ?: return null
        val Out = IntArray(B.width * B.height + 2); Out[0] = B.width; Out[1] = B.height; B.getPixels(Out, 2, B.width, 0, 0, B.width, B.height); B.recycle(); return Out
    }
}

/** Экран с миром. Движок живёт в собственном потоке рисования: всё, что его касается, передавайте через Post. Когда картинка не меняется, кадр не показывается заново и батарея не тратится */
class FrozenView(Context: Context, private val Mode: Mode = frozen.engine.Mode.Offline, private val Ready: (Engine) -> Unit) : SurfaceView(Context), SurfaceHolder.Callback {
    private val Queue = ConcurrentLinkedQueue<(Engine) -> Unit>()
    @Volatile private var Loop: Thread? = null
    @Volatile private var Running = false
    @Volatile private var Paused = false
    private var Core: Engine? = null
    @Volatile private var Wide = 1
    @Volatile private var High = 1

    init { holder.addCallback(this); isFocusable = true; isFocusableInTouchMode = true }
    fun Post(Do: (Engine) -> Unit) { Queue.add(Do) }
    fun Pause() { Paused = true }
    fun Resume() { Paused = false }
    fun Close() { Stop(); Core?.close(); Core = null } // Вызвать из onDestroy

    override fun surfaceCreated(holder: SurfaceHolder) { Running = true; Loop = Thread({ Work(holder) }, "Frozen").also { it.start() } }
    override fun surfaceChanged(holder: SurfaceHolder, format: Int, width: Int, height: Int) { Wide = width; High = height }
    override fun surfaceDestroyed(holder: SurfaceHolder) = Stop()
    private fun Stop() { Running = false; Loop?.join(); Loop = null }

    private fun Work(Holder: SurfaceHolder) {
        val Display: EGLDisplay = EGL14.eglGetDisplay(EGL14.EGL_DEFAULT_DISPLAY); val Two = IntArray(2); EGL14.eglInitialize(Display, Two, 0, Two, 1)
        val Kinds = arrayOfNulls<EGLConfig>(1); val Count = IntArray(1); EGL14.eglChooseConfig(Display, intArrayOf(EGL14.EGL_RENDERABLE_TYPE, 0x40, EGL14.EGL_RED_SIZE, 8, EGL14.EGL_GREEN_SIZE, 8, EGL14.EGL_BLUE_SIZE, 8, EGL14.EGL_DEPTH_SIZE, 24, EGL14.EGL_NONE), 0, Kinds, 0, 1, Count, 0)
        val Place: EGLContext = EGL14.eglCreateContext(Display, Kinds[0], EGL14.EGL_NO_CONTEXT, intArrayOf(EGL14.EGL_CONTEXT_CLIENT_VERSION, 3, EGL14.EGL_NONE), 0); val Window: EGLSurface = EGL14.eglCreateWindowSurface(Display, Kinds[0], Holder.surface, intArrayOf(EGL14.EGL_NONE), 0)
        if (!EGL14.eglMakeCurrent(Display, Window, Window, Place)) { post { throw IllegalStateException("Нужен OpenGL ES 3.0") }; return }
        val E = Core ?: Engine(Mode).also { Core = it; it.InterfaceScale(resources.displayMetrics.density); it.OnKeyboard = { Show, Text -> post { Keyboard(Show, Text) } }; Ready(it) }
        E.ContextLost(); var Last = System.nanoTime()
        while (Running) {
            val Now = System.nanoTime(); val Dt = ((Now - Last) / 1e9f).coerceIn(0f, .25f); Last = Now
            while (true) (Queue.poll() ?: break)(E)
            if (Paused) { Thread.sleep(50); continue }
            E.Step(Dt); if (E.Draw(Wide, High, Dt)) EGL14.eglSwapBuffers(Display, Window) else Thread.sleep(maxOf(1L, 16 - (System.nanoTime() - Now) / 1000000))
        }
        EGL14.eglMakeCurrent(Display, EGL14.EGL_NO_SURFACE, EGL14.EGL_NO_SURFACE, EGL14.EGL_NO_CONTEXT); EGL14.eglDestroySurface(Display, Window); EGL14.eglDestroyContext(Display, Place)
    }

    override fun onTouchEvent(event: MotionEvent): Boolean {
        fun Say(I: Int, Phase: Int) { val Id = event.getPointerId(I); val X = event.getX(I); val Y = event.getY(I); Post { it.Touch(Id, Phase, X, Y) } }
        when (event.actionMasked) {
            MotionEvent.ACTION_DOWN, MotionEvent.ACTION_POINTER_DOWN -> Say(event.actionIndex, 0); MotionEvent.ACTION_UP, MotionEvent.ACTION_POINTER_UP -> Say(event.actionIndex, 2)
            MotionEvent.ACTION_MOVE -> for (I in 0 until event.pointerCount) Say(I, 1); MotionEvent.ACTION_CANCEL -> for (I in 0 until event.pointerCount) Say(I, 2)
        }
        return true
    }
    private val Names = mapOf(KeyEvent.KEYCODE_SPACE to "Space", KeyEvent.KEYCODE_ENTER to "Return", KeyEvent.KEYCODE_DEL to "Backspace", KeyEvent.KEYCODE_DPAD_UP to "Up", KeyEvent.KEYCODE_DPAD_DOWN to "Down", KeyEvent.KEYCODE_DPAD_LEFT to "Left", KeyEvent.KEYCODE_DPAD_RIGHT to "Right", KeyEvent.KEYCODE_SHIFT_LEFT to "LeftShift", KeyEvent.KEYCODE_TAB to "Tab")
    private fun Press(Code: Int, Down: Boolean): Boolean { val N = Names[Code] ?: if (Code in KeyEvent.KEYCODE_A..KeyEvent.KEYCODE_Z) ('A' + (Code - KeyEvent.KEYCODE_A)).toString() else return false; Post { it.Key(N, Down) }; return true }
    override fun onKeyDown(keyCode: Int, event: KeyEvent) = Press(keyCode, true) || super.onKeyDown(keyCode, event)
    override fun onKeyUp(keyCode: Int, event: KeyEvent) = Press(keyCode, false) || super.onKeyUp(keyCode, event)
    private var Draft = ""
    private fun Keyboard(Show: Boolean, Text: String) { val M = context.getSystemService(Context.INPUT_METHOD_SERVICE) as InputMethodManager; Draft = Text; if (Show) { requestFocus(); M.restartInput(this); M.showSoftInput(this, 0) } else M.hideSoftInputFromWindow(windowToken, 0) }
    override fun onCheckIsTextEditor() = true
    override fun onCreateInputConnection(outAttrs: EditorInfo): InputConnection {
        outAttrs.inputType = InputType.TYPE_CLASS_TEXT; outAttrs.imeOptions = EditorInfo.IME_ACTION_DONE or EditorInfo.IME_FLAG_NO_EXTRACT_UI
        return object : BaseInputConnection(this, true) { // Что набрано на экранной клавиатуре, то и в поле
            init { editable?.append(Draft) }
            private fun Sync(Ok: Boolean): Boolean { val T = editable.toString(); Post { it.Type(T, true) }; return Ok }
            override fun commitText(text: CharSequence, newCursorPosition: Int) = Sync(super.commitText(text, newCursorPosition))
            override fun setComposingText(text: CharSequence, newCursorPosition: Int) = Sync(super.setComposingText(text, newCursorPosition))
            override fun deleteSurroundingText(beforeLength: Int, afterLength: Int) = Sync(super.deleteSurroundingText(beforeLength, afterLength))
            override fun performEditorAction(editorAction: Int): Boolean { Post { it.Key("Return", true) }; return true }
        }
    }
}
