package app.carry.sync

import android.app.Activity
import android.app.PendingIntent
import android.content.ClipData
import android.content.ClipDescription
import android.content.ClipboardManager
import android.content.Context
import android.content.Intent
import android.graphics.BitmapFactory
import android.net.Uri
import android.os.Bundle
import android.service.quicksettings.TileService
import androidx.core.content.FileProvider
import org.json.JSONObject
import java.io.ByteArrayOutputStream
import java.io.File

object Clip {
    private val cm get() = Link.app.getSystemService(ClipboardManager::class.java)
    /** What we last sent or received, so it doesn't bounce back. */
    @Volatile private var last = 0
    private var skipped = 0L

    fun put(m: JSONObject, blob: ByteArray?) {
        val clip = if (m.optString("kind") == "image") {
            blob ?: return
            last = blob.contentHashCode()
            val dir = File(Link.app.cacheDir, "clip").apply { mkdirs() }
            // Keep a few: an app may still be pasting the previous one.
            dir.listFiles()?.sortedByDescending { it.lastModified() }?.drop(3)?.forEach { it.delete() }
            val f = File(dir, "picture-${System.currentTimeMillis()}.png").apply { writeBytes(blob) }
            ClipData(ClipDescription("Picture", arrayOf("image/png")), ClipData.Item(FileProvider.getUriForFile(Link.app, "app.carry.sync.files", f)))
        } else {
            val t = m.optString("text")
            last = t.hashCode()
            ClipData.newPlainText("Text", t)
        }
        Link.main.post { runCatching { cm.setPrimaryClip(clip) } }
    }

    enum class Sent { YES, SAME, EMPTY, OFFLINE }

    /** Only works while something of ours has the focus. `auto`: skip repeats and passwords. */
    fun push(auto: Boolean): Sent {
        val c = runCatching { cm.primaryClip }.getOrNull() ?: return Sent.EMPTY
        if (c.itemCount == 0) return Sent.EMPTY
        val secret = c.description.extras?.getBoolean("android.content.extra.IS_SENSITIVE") == true
        if (auto && secret && !Link.prefs.getBoolean("private", false)) {
            // Once per copy. This is read several times.
            if (c.description.timestamp != skipped) {
                skipped = c.description.timestamp
                Trail.add("a private copy stayed on this phone")
                LinkService.instance?.keptPrivate()
            }
            return Sent.SAME
        }
        val item = c.getItemAt(0)
        val u = item.uri
        if (u != null && u.scheme == "content") {
            if (u.authority == "app.carry.sync.files" && auto) return Sent.SAME
            val type = runCatching { Link.app.contentResolver.getType(u) }.getOrNull() ?: ""
            if (type.startsWith("image/")) {
                val png = picture(u) ?: return Sent.EMPTY
                val h = png.contentHashCode()
                if (auto && h == last) return Sent.SAME
                return if (Link.tell(obj("k" to "clip", "kind" to "image", "manual" to !auto), png)) { last = h; Sent.YES } else Sent.OFFLINE
            }
        }
        val t = item.coerceToText(Link.app)?.toString() ?: ""
        if (t.isEmpty()) return Sent.EMPTY
        if (auto && t.hashCode() == last) return Sent.SAME
        return if (text(t, !auto, secret)) { last = t.hashCode(); Sent.YES } else Sent.OFFLINE
    }

    fun text(t: String, manual: Boolean, secret: Boolean = false) = Link.tell(obj("k" to "clip", "kind" to "text", "text" to t, "manual" to manual, "private" to secret))

    /** Any picture as PNG, which is what the laptop's clipboard wants. */
    fun picture(u: Uri): ByteArray? = runCatching {
        val b = Link.app.contentResolver.openInputStream(u)!!.use { it.readBytes() }
        val png = b.size > 8 && b[0] == 0x89.toByte() && b[1] == 'P'.code.toByte()
        if (png) return b
        val o = BitmapFactory.Options().apply { inJustDecodeBounds = true }
        BitmapFactory.decodeByteArray(b, 0, b.size, o)
        // A 50 MP camera photo would not fit in memory twice. Screens are far smaller.
        var s = 1
        while (o.outWidth.toLong() * o.outHeight / (s * s) > 16_000_000) s *= 2
        val bmp = BitmapFactory.decodeByteArray(b, 0, b.size, BitmapFactory.Options().apply { inSampleSize = s })
        ByteArrayOutputStream().also { bmp.compress(android.graphics.Bitmap.CompressFormat.PNG, 100, it) }.toByteArray()
    }.getOrNull()

    fun report(s: Sent): String = when (s) {
        Sent.YES, Sent.SAME -> "On your laptop's clipboard"
        Sent.EMPTY -> "The clipboard is empty"
        Sent.OFFLINE -> "Your laptop isn't connected"
    }

    fun intent(c: Context): PendingIntent =
        PendingIntent.getActivity(c, 1, Intent(c, ClipActivity::class.java).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK), PendingIntent.FLAG_IMMUTABLE)
}

/** Invisible. Takes the focus, reads the clipboard once, leaves. */
class ClipActivity : Activity() {
    private var did = false

    override fun onWindowFocusChanged(has: Boolean) {
        super.onWindowFocusChanged(has)
        if (!has || did) return
        did = true
        val r = Clip.push(false)
        android.widget.Toast.makeText(this, Clip.report(r), android.widget.Toast.LENGTH_SHORT).show()
        finish()
    }
}

class ClipTile : TileService() {
    override fun onClick() {
        if (android.os.Build.VERSION.SDK_INT >= 34) startActivityAndCollapse(Clip.intent(this))
        else @Suppress("DEPRECATION", "StartActivityAndCollapseDeprecated") startActivityAndCollapse(Intent(this, ClipActivity::class.java).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK))
    }
}

/** The share sheet and the "Copy to laptop" entry on selected text. */
class ShareActivity : Activity() {
    override fun onCreate(b: Bundle?) {
        super.onCreate(b)
        LinkService.start(this)
        val i = intent
        val toast = { s: String -> android.widget.Toast.makeText(applicationContext, s, android.widget.Toast.LENGTH_SHORT).show() }
        val uris = when (i.action) {
            Intent.ACTION_SEND -> listOfNotNull(stream(i))
            Intent.ACTION_SEND_MULTIPLE -> streams(i)
            else -> listOf()
        }
        if (uris.isNotEmpty()) {
            // Our permission to read these ends with this activity, so open them before leaving.
            Link.work.post {
                Link.send(uris)
                runOnUiThread {
                    toast(if (Link.online) (if (uris.size == 1) "Sending" else "Sending ${uris.size} files") else if (Link.laptops.isEmpty()) "Open the app and pair your laptop first" else "Sends when your laptop is back")
                    finish()
                }
            }
            return
        }
        val text = (i.getCharSequenceExtra(Intent.EXTRA_PROCESS_TEXT) ?: i.getCharSequenceExtra(Intent.EXTRA_TEXT))?.toString()
        if (!text.isNullOrBlank()) Link.work.post {
            val ok = Clip.text(text, true)
            // A shared link opens. Everything else just lands on the clipboard.
            val url = Regex("https?://\\S+").find(text)?.value
            val link = i.action == Intent.ACTION_SEND && url != null && text.length < url.length + 200
            if (ok && link) Link.tell(obj("k" to "url", "url" to url))
            Link.main.post { toast(if (!ok) "Your laptop isn't connected" else if (link) "Opened on your laptop" else "On your laptop's clipboard") }
        }
        finish()
    }

    @Suppress("DEPRECATION")
    private fun stream(i: Intent): Uri? = i.getParcelableExtra(Intent.EXTRA_STREAM)
    @Suppress("DEPRECATION")
    private fun streams(i: Intent): List<Uri> = i.getParcelableArrayListExtra<Uri>(Intent.EXTRA_STREAM)?.filterNotNull() ?: listOf()
}
