package app.carry.sync

import android.accessibilityservice.AccessibilityService
import android.graphics.PixelFormat
import android.os.SystemClock
import android.util.Log
import android.view.Gravity
import android.view.View
import android.view.WindowManager
import android.view.accessibility.AccessibilityEvent

/**
 * Optional. Notices a copy and sends it without a tap.
 *
 * Android only lets the app in front read the clipboard. This puts up an
 * invisible one-pixel window that is in front for a moment, reads, and goes.
 * It never asks for screen contents: the service is declared without that right.
 */
class CopyWatch : AccessibilityService() {
    companion object {
        @Volatile var instance: CopyWatch? = null
    }

    private var view: View? = null
    private var lastRead = 0L
    private val words by lazy {
        listOf(android.R.string.copy, android.R.string.cut, android.R.string.copyUrl).map { getString(it).lowercase() }.toSet() + setOf("copy", "cut", "copied")
    }

    override fun onServiceConnected() { instance = this }
    override fun onDestroy() { instance = null; super.onDestroy() }
    override fun onInterrupt() {}

    override fun onAccessibilityEvent(e: AccessibilityEvent) {
        if (!Link.prefs.getBoolean("clipboard", true) || !Link.online) return
        val pkg = e.packageName?.toString() ?: return
        if (pkg == packageName) return
        val said = (e.text.joinToString(" ") + " " + (e.contentDescription ?: "")).lowercase().trim()
        val hit = when (e.eventType) {
            // The "Copy" entry of a menu, or a copy button in some app.
            AccessibilityEvent.TYPE_VIEW_CLICKED -> said.length < 40 && words.any { said.contains(it) }
            // Android's own "copied" bubble, or a toast that says so.
            AccessibilityEvent.TYPE_WINDOW_STATE_CHANGED -> pkg == "com.android.systemui" && said.contains("clipboard")
            AccessibilityEvent.TYPE_NOTIFICATION_STATE_CHANGED -> e.className?.contains("Toast") == true && (said.contains("clipboard") || said.contains("copied"))
            else -> false
        }
        if (hit) {
            Log.i("yeet", "copy noticed, event ${e.eventType}")
            Link.main.postDelayed(::look, 350)
        }
    }

    private fun look() {
        val now = SystemClock.uptimeMillis()
        if (view != null || now - lastRead < 700) return
        lastRead = now
        val v = object : View(this) {
            override fun onWindowFocusChanged(has: Boolean) {
                super.onWindowFocusChanged(has)
                if (has) { Log.i("yeet", "copy read: ${Clip.push(true)}"); drop() }
            }
        }
        val p = WindowManager.LayoutParams(
            1, 1, WindowManager.LayoutParams.TYPE_ACCESSIBILITY_OVERLAY,
            WindowManager.LayoutParams.FLAG_NOT_TOUCHABLE or WindowManager.LayoutParams.FLAG_NOT_TOUCH_MODAL or
                WindowManager.LayoutParams.FLAG_ALT_FOCUSABLE_IM, // The keyboard stays where it is.
            PixelFormat.TRANSLUCENT,
        ).apply { gravity = Gravity.TOP or Gravity.START }
        runCatching { getSystemService(WindowManager::class.java).addView(v, p); view = v }.onFailure { Log.w("yeet", "no window for reading", it) }
        Link.main.postDelayed(::drop, 1500)
    }

    private fun drop() {
        val v = view ?: return
        view = null
        runCatching { getSystemService(WindowManager::class.java).removeViewImmediate(v) }
    }
}
