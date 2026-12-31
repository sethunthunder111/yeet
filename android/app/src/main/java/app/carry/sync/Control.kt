package app.carry.sync

import android.accessibilityservice.AccessibilityService
import android.accessibilityservice.GestureDescription
import android.annotation.SuppressLint
import android.graphics.Color
import android.graphics.Path
import android.graphics.PixelFormat
import android.graphics.Point
import android.graphics.PointF
import android.os.Build
import android.view.Gravity
import android.view.KeyEvent
import android.view.WindowManager
import android.view.accessibility.AccessibilityEvent
import android.view.inputmethod.EditorInfo
import android.widget.TextView
import org.json.JSONObject

/**
 * The laptop's hand on the phone, only while [Screen] is showing something. It taps, swipes and types.
 * It's declared without the right to look at what is on the screen, and asks to be told about nothing.
 */
class Control : AccessibilityService() {
    companion object {
        @Volatile var instance: Control? = null
        val on get() = instance != null
    }

    private val main get() = Link.main

    override fun onServiceConnected() { instance = this; Trail.add("control: allowed"); Link.work.post { Screen.controlled() } }
    override fun onUnbind(i: android.content.Intent?): Boolean { shut(); instance = null; Trail.add("control: switched off"); Link.work.post { Screen.controlled() }; return super.onUnbind(i) }
    override fun onAccessibilityEvent(e: AccessibilityEvent?) {}
    override fun onInterrupt() {}

    fun begin() = main.post {
        // The laptop has a keyboard. The one on the screen would only push the app out of shape.
        runCatching { softKeyboardController.showMode = SHOW_MODE_HIDDEN }
        awake()
    }
    fun end() = main.post { shut() }
    private fun shut() {
        lift(); hold?.let { runCatching { wm.removeView(it) } }; hold = null
        runCatching { softKeyboardController.showMode = SHOW_MODE_AUTO }
        todo.clear(); stroke = null; busy = false
    }

    // ---- the screen ----

    private val wm get() = getSystemService(WindowManager::class.java)
    private var hold: android.view.View? = null
    private var black: android.view.View? = null

    private fun params(size: Int, flags: Int) = WindowManager.LayoutParams(size, size, WindowManager.LayoutParams.TYPE_ACCESSIBILITY_OVERLAY,
        flags or WindowManager.LayoutParams.FLAG_NOT_FOCUSABLE or WindowManager.LayoutParams.FLAG_NOT_TOUCHABLE or WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON, PixelFormat.TRANSLUCENT).apply { gravity = Gravity.TOP or Gravity.START }

    /** One clear dot that keeps the phone from locking, which would end it all. */
    private fun awake() {
        if (hold == null) runCatching { hold = android.view.View(this).also { wm.addView(it, params(1, 0)) } }
    }

    /**
     * Black, at the lowest brightness, over everything. Android shows the laptop only the app that was picked, so this
     * isn't in the picture, and presses from the laptop go through to the app below. So do a finger's, which is
     * why it says how to end it.
     */
    fun cover(on: Boolean) = main.post {
        if (!on) return@post lift()
        if (black != null) return@post
        val v = TextView(this).apply {
            setBackgroundColor(Color.BLACK)
            setTextColor(0xFF4A4A4A.toInt())
            textSize = 15f
            gravity = Gravity.CENTER
            setPadding(60, 0, 60, 0)
            text = "Your laptop is using this phone.\nPress the power button to end it."
        }
        val p = params(WindowManager.LayoutParams.MATCH_PARENT, WindowManager.LayoutParams.FLAG_LAYOUT_IN_SCREEN or WindowManager.LayoutParams.FLAG_LAYOUT_NO_LIMITS).apply {
            screenBrightness = 0f
            buttonBrightness = 0f
            layoutInDisplayCutoutMode = WindowManager.LayoutParams.LAYOUT_IN_DISPLAY_CUTOUT_MODE_ALWAYS
            if (Build.VERSION.SDK_INT >= 30) { setFitInsetsTypes(0) }
        }
        runCatching { wm.addView(v, p); black = v; Trail.add("control: phone's screen covered") }.onFailure { Trail.add("control: no cover: ${it.javaClass.simpleName}") }
    }
    private fun lift() { black?.let { runCatching { wm.removeView(it) }; Trail.add("control: cover off") }; black = null }

    // ---- the mouse ----

    private class Touch(val kind: Char, var x: Float, var y: Float)
    private val todo = ArrayDeque<Touch>()
    private var stroke: GestureDescription.StrokeDescription? = null
    private var at = PointF()
    private var busy = false

    private fun touch(kind: Char, x: Float, y: Float) {
        val l = todo.lastOrNull()
        if (kind == 'm' && l?.kind == 'm') { l.x = x; l.y = y } else todo.addLast(Touch(kind, x, y))
        next()
    }

    /** Android takes a finger's way in pieces, one after the other. Each piece goes to where the mouse is by then. */
    private fun next() {
        if (busy) return
        val t = todo.removeFirstOrNull() ?: return
        val was = stroke
        val s = when {
            t.kind == 'd' && was == null -> { at = PointF(t.x, t.y); GestureDescription.StrokeDescription(dot(at), 0, 1, true) }
            t.kind == 'd' -> { todo.addFirst(t); was!!.continueStroke(dot(at), 0, 1, false) } // The last one never ended.
            was == null -> return next()
            else -> {
                val to = PointF(t.x, t.y)
                val p = Path().apply { moveTo(at.x, at.y); if (to != at) lineTo(to.x, to.y) }
                at = to
                was.continueStroke(p, 0, if (t.kind == 'm') 14 else 1, t.kind == 'm')
            }
        }
        busy = true
        stroke = if (s.willContinue()) s else null
        val sent = dispatchGesture(GestureDescription.Builder().addStroke(s).build(), object : GestureResultCallback() {
            override fun onCompleted(g: GestureDescription?) { busy = false; next() }
            // A finger on the phone came in between, and that one wins.
            override fun onCancelled(g: GestureDescription?) { busy = false; stroke = null; while (todo.firstOrNull()?.kind.let { it == 'm' || it == 'u' }) todo.removeFirst(); next() }
        }, null)
        if (!sent) { busy = false; stroke = null; Trail.once("gesture", "control: Android refused a gesture") }
    }
    private fun dot(p: PointF) = Path().apply { moveTo(p.x, p.y) }

    // ---- everything the laptop sends ----

    fun press(m: JSONObject, size: Point) = main.post {
        when (m.optString("k")) {
            "d", "m", "u" -> touch(m.getString("k")[0], (m.optDouble("x").coerceIn(0.0, 1.0) * (size.x - 1)).toFloat(), (m.optDouble("y").coerceIn(0.0, 1.0) * (size.y - 1)).toFloat())
            "back" -> performGlobalAction(GLOBAL_ACTION_BACK)
            "home" -> performGlobalAction(GLOBAL_ACTION_HOME)
            "recents" -> performGlobalAction(GLOBAL_ACTION_RECENTS)
            "text", "key", "menu" -> if (Build.VERSION.SDK_INT >= 33) type(m)
        }
    }

    @SuppressLint("NewApi")
    private fun type(m: JSONObject) {
        val im = inputMethod ?: return
        val c = im.currentInputConnection ?: return
        when (m.getString("k")) {
            "text" -> c.commitText(m.getString("t").take(20_000), 1, null)
            "menu" -> c.performContextMenuAction(when (m.optString("act")) { "copy" -> android.R.id.copy; "cut" -> android.R.id.cut; "all" -> android.R.id.selectAll; "undo" -> android.R.id.undo; else -> android.R.id.paste })
            "key" -> {
                val code = m.getInt("code")
                val info = im.currentInputEditorInfo
                val act = (info?.imeOptions ?: 0) and EditorInfo.IME_MASK_ACTION
                val plain = (info?.imeOptions ?: 0) and EditorInfo.IME_FLAG_NO_ENTER_ACTION == 0
                if (code == KeyEvent.KEYCODE_ENTER && m.optInt("meta") == 0 && plain && act > EditorInfo.IME_ACTION_NONE) { c.performEditorAction(act); return }
                val t = android.os.SystemClock.uptimeMillis()
                for (a in intArrayOf(KeyEvent.ACTION_DOWN, KeyEvent.ACTION_UP)) c.sendKeyEvent(KeyEvent(t, t, a, code, 0, m.optInt("meta")))
            }
        }
    }
}
