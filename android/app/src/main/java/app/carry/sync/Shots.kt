package app.carry.sync

import android.content.ContentUris
import android.content.Context
import android.content.pm.PackageManager
import android.database.ContentObserver
import android.net.Uri
import android.os.Build
import android.os.PowerManager
import android.provider.MediaStore

/** New screenshot on the phone: straight onto the laptop's clipboard. */
class Shots(private val c: Context) : ContentObserver(Link.work) {
    companion object {
        val permission = if (Build.VERSION.SDK_INT >= 33) android.Manifest.permission.READ_MEDIA_IMAGES else android.Manifest.permission.READ_EXTERNAL_STORAGE
        private const val SOME = "android.permission.READ_MEDIA_VISUAL_USER_SELECTED"
        /** Asking for both makes Android offer "Allow all" again after "Select photos". */
        val asks get() = if (Build.VERSION.SDK_INT >= 34) arrayOf(permission, SOME) else arrayOf(permission)
        fun allowed(c: Context) = c.checkSelfPermission(permission) == PackageManager.PERMISSION_GRANTED
        fun onlySome(c: Context) = !allowed(c) && Build.VERSION.SDK_INT >= 34 && c.checkSelfPermission(SOME) == PackageManager.PERMISSION_GRANTED
        private const val EVERY = 5000L
        private val media = MediaStore.Images.Media.EXTERNAL_CONTENT_URI
    }

    private class Pic(val id: Long, val age: Long, val folder: String, val shot: Boolean)

    private var lastId = -1L
    private var on = false
    private var waiting = false
    private var why = "change"

    fun begin() {
        if (on) return
        if (!allowed(c)) return Trail.once("shots", "screenshots: " + if (onlySome(c)) "only some photos are allowed, so new ones can't be seen" else "photos aren't allowed")
        on = true
        lastId = newest()?.id ?: 0
        c.contentResolver.registerContentObserver(media, true, this)
        // Some phones are lazy about telling apps. A look now and then, only while the screen is on, costs next to nothing.
        Link.work.postDelayed(look, EVERY)
        Trail.once("shots", "screenshots: watching")
    }

    fun end() {
        if (on) c.contentResolver.unregisterContentObserver(this)
        Link.work.removeCallbacks(look); Link.work.removeCallbacks(check)
        on = false
        waiting = false
    }

    /** The newest finished picture of any kind. */
    private fun newest(): Pic? = runCatching {
        val cols = arrayOf(MediaStore.Images.Media._ID, MediaStore.Images.Media.DATE_ADDED, MediaStore.Images.Media.RELATIVE_PATH, MediaStore.Images.Media.DISPLAY_NAME)
        c.contentResolver.query(media, cols, "${MediaStore.Images.Media._ID} > ? AND ${MediaStore.Images.Media.IS_PENDING}=0", arrayOf("$lastId"), "${MediaStore.Images.Media._ID} DESC")?.use {
            var first: Pic? = null
            var n = 0
            // A photo or a download can land right after a screenshot.
            while (n++ < 20 && it.moveToNext()) {
                val folder = it.getString(2) ?: ""
                val shot = listOf(folder, it.getString(3) ?: "").any { s -> s.contains("screenshot", true) || s.contains("screen_shot", true) || s.contains("screencapture", true) }
                val p = Pic(it.getLong(0), System.currentTimeMillis() / 1000 - it.getLong(1), folder, shot)
                if (shot) return@use p
                if (first == null) first = p
            }
            first
        }
    }.onFailure { Trail.once("shots-ask", "screenshots: can't look at the photo list: ${it.message}") }.getOrNull()

    private val check = Runnable {
        waiting = false
        val p = newest() ?: return@Runnable
        if (p.id <= lastId) return@Runnable
        lastId = p.id
        // Only the folder is logged. A file's name can say something private.
        if (!p.shot) return@Runnable Trail.add("new picture in ${p.folder}, not a screenshot")
        // Restored backups and moved files also show up as new. Only a fresh shot counts.
        if (p.age > 90) return@Runnable Trail.add("screenshot skipped: it's ${p.age} s old")
        if (!Link.prefs.getBoolean("shots", true)) return@Runnable Trail.add("screenshot skipped: switched off")
        Trail.add("screenshot noticed in ${p.folder} (by $why, ${p.age} s old)")
        send(p.id, 0)
    }

    private fun send(id: Long, turn: Int) {
        fun again(what: String) {
            if (turn >= 12) return Trail.add("screenshot not sent: $what")
            if (turn == 0) Trail.add("screenshot waits: $what")
            Link.work.postDelayed({ if (id == lastId) send(id, turn + 1) }, if (turn < 3) 700L else 3000L)
        }
        if (!Link.online) return again("the laptop isn't connected")
        val png = Clip.picture(ContentUris.withAppendedId(media, id)) ?: return again("the picture can't be read yet")
        if (Link.tell(obj("k" to "clip", "kind" to "image", "shot" to true), png)) Trail.add("screenshot sent, ${png.size / 1000} KB, over ${Net.brief()}")
        else again("the laptop didn't take it")
    }

    private val look = object : Runnable {
        override fun run() {
            if (!on) return
            if (Link.online && !waiting && c.getSystemService(PowerManager::class.java).isInteractive) { why = "looking"; check.run() }
            Link.work.postDelayed(this, EVERY)
        }
    }

    override fun onChange(self: Boolean, uri: Uri?) {
        // One screenshot causes several changes in a row, and a big transfer causes them all the time.
        if (waiting) return
        waiting = true
        why = "change"
        Link.work.postDelayed(check, 250)
    }
}
