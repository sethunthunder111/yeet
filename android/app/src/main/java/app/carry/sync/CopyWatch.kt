package app.carry.sync

import android.accessibilityservice.AccessibilityService
import android.graphics.PixelFormat
import android.os.SystemClock
import android.provider.Settings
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
 * It can't look around the screen: the service is declared without that right. Android does
 * tell it what is pressed, the text box being edited and the app in front. None of that is kept or sent.
 */
class CopyWatch : AccessibilityService() {
    companion object {
        @Volatile var instance: CopyWatch? = null
        // Android may take the service away and bring it back. That alone is not a change of app.
        private var front: String? = null
    }

    private var view: View? = null
    private var lastRead = 0L
    private var selected = false
    private var got = false
    private var tries = 0
    private val reader = Runnable { tries = 0; look() }
    private val again = Runnable { look() }
    private val dropper = Runnable {
        drop()
        // A busy phone may not hand over the focus in time. The copy would be lost without a word.
        if (!got && tries++ < 2) {
            Log.i("yeet", "copy not read, no focus. Once more")
            Link.main.postDelayed(again, 500)
        }
    }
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
        // Some apps have copy buttons without a label. Leaving the app is the second chance to catch those.
        if (e.eventType == AccessibilityEvent.TYPE_WINDOW_STATE_CHANGED && pkg != "com.android.systemui" && !isKeyboard(pkg)) {
            if (front != null && front != pkg) { Link.main.removeCallbacks(reader); Link.main.postDelayed(reader, 500) }
            front = pkg
        }
        val hit = when (e.eventType) {
            // The "Copy" entry of a menu, or a copy button in some app.
            AccessibilityEvent.TYPE_VIEW_CLICKED -> said.length < 40 && words.any { said.contains(it) }
            // Android's own "copied" bubble, or a toast that says so.
            AccessibilityEvent.TYPE_WINDOW_STATE_CHANGED -> pkg == "com.android.systemui" && said.length < 60 && said.contains("clipboard")
            AccessibilityEvent.TYPE_NOTIFICATION_STATE_CHANGED -> e.className?.contains("Toast") == true &&
                !said.contains("yeet") && ( // Android's note that we just read it.
                said.contains("clipboard") || said.contains("copied"))
            AccessibilityEvent.TYPE_ANNOUNCEMENT -> said.contains("clipboard") || said.contains("copied")
            // Pressing Copy lets go of the selected words. So does tapping away, and then the read finds nothing new.
            AccessibilityEvent.TYPE_VIEW_TEXT_SELECTION_CHANGED -> {
                val was = selected
                selected = e.fromIndex != e.toIndex
                was && !selected
            }
            else -> false
        }
        // Reading takes the focus for a blink, and a key pressed in that blink would be lost. So wait until the typing stops.
        if (!hit && e.eventType == AccessibilityEvent.TYPE_VIEW_TEXT_SELECTION_CHANGED) {
            for (r in listOf(reader, again)) if (Link.main.hasCallbacks(r)) {
                Link.main.removeCallbacks(r)
                Link.main.postDelayed(r, 900)
            }
        }
        if (hit) {
            Log.i("yeet", "copy noticed, event ${e.eventType}")
            Link.main.removeCallbacks(reader); Link.main.removeCallbacks(again)
            Link.main.postDelayed(reader, if (e.eventType == AccessibilityEvent.TYPE_VIEW_TEXT_SELECTION_CHANGED) 600 else 350)
        }
    }

    private fun isKeyboard(pkg: String) =
        Settings.Secure.getString(contentResolver, Settings.Secure.DEFAULT_INPUT_METHOD)?.startsWith("$pkg/") == true

    private fun look() {
        val now = SystemClock.uptimeMillis()
        if (view != null || now - lastRead < 700) {
            Link.main.removeCallbacks(again)
            Link.main.postDelayed(again, 700)
            return
        }
        lastRead = now
        got = false
        val v = object : View(this) {
            override fun onWindowFocusChanged(has: Boolean) {
                super.onWindowFocusChanged(has)
                if (!has || got) return
                got = true
                Log.i("yeet", "copy read: ${Clip.push(true)}")
                // Not from in here: Android still uses this window after telling it about focus, and crashes if it's gone.
                Link.main.post(dropper)
            }
        }
        val p = WindowManager.LayoutParams(
            1, 1, WindowManager.LayoutParams.TYPE_ACCESSIBILITY_OVERLAY,
            WindowManager.LayoutParams.FLAG_NOT_TOUCHABLE or WindowManager.LayoutParams.FLAG_NOT_TOUCH_MODAL or
                WindowManager.LayoutParams.FLAG_ALT_FOCUSABLE_IM, // The keyboard stays where it is.
            PixelFormat.TRANSLUCENT,
        ).apply { gravity = Gravity.TOP or Gravity.START }
        runCatching { getSystemService(WindowManager::class.java).addView(v, p); view = v }.onFailure { Log.w("yeet", "no window for reading", it) }
        Link.main.postDelayed(dropper, 1500)
    }

    private fun drop() {
        Link.main.removeCallbacks(dropper)
        val v = view ?: return
        view = null
        runCatching { getSystemService(WindowManager::class.java).removeViewImmediate(v) }
    }
}
