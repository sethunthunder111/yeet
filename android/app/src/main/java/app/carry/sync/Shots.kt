package app.carry.sync

import android.content.ContentUris
import android.content.Context
import android.content.pm.PackageManager
import android.database.ContentObserver
import android.net.Uri
import android.os.Build
import android.provider.MediaStore

/** New screenshot on the phone: straight onto the laptop's clipboard. */
class Shots(private val c: Context) : ContentObserver(Link.work) {
    companion object {
        val permission = if (Build.VERSION.SDK_INT >= 33) android.Manifest.permission.READ_MEDIA_IMAGES else android.Manifest.permission.READ_EXTERNAL_STORAGE
        fun allowed(c: Context) = c.checkSelfPermission(permission) == PackageManager.PERMISSION_GRANTED
    }

    private var lastId = -1L
    private var on = false

    fun begin() {
        if (on || !allowed(c)) return
        on = true
        lastId = newest()?.first ?: 0
        c.contentResolver.registerContentObserver(MediaStore.Images.Media.EXTERNAL_CONTENT_URI, true, this)
    }

    fun end() {
        if (on) c.contentResolver.unregisterContentObserver(this)
        on = false
    }

    /** Id and age in seconds of the newest finished screenshot. */
    private fun newest(): Pair<Long, Long>? = runCatching {
        val m = MediaStore.Images.Media.EXTERNAL_CONTENT_URI
        val cols = arrayOf(MediaStore.Images.Media._ID, MediaStore.Images.Media.DATE_ADDED)
        val sel = "${MediaStore.Images.Media.IS_PENDING}=0 AND (${MediaStore.Images.Media.RELATIVE_PATH} LIKE '%screenshot%' OR ${MediaStore.Images.Media.DISPLAY_NAME} LIKE 'screenshot%')"
        c.contentResolver.query(m, cols, sel, null, "${MediaStore.Images.Media._ID} DESC")?.use {
            if (it.moveToFirst()) it.getLong(0) to System.currentTimeMillis() / 1000 - it.getLong(1) else null
        }
    }.getOrNull()

    private val check = Runnable {
        val (id, age) = newest() ?: return@Runnable
        if (id <= lastId) return@Runnable
        lastId = id
        // Restored backups and moved files also show up as new. Only a fresh shot counts.
        if (age > 60 || !Link.prefs.getBoolean("shots", true)) return@Runnable
        val png = Clip.picture(ContentUris.withAppendedId(MediaStore.Images.Media.EXTERNAL_CONTENT_URI, id)) ?: return@Runnable
        Link.tell(obj("k" to "clip", "kind" to "image", "shot" to true), png)
    }

    override fun onChange(self: Boolean, uri: Uri?) {
        // One screenshot causes several changes in a row.
        Link.work.removeCallbacks(check)
        Link.work.postDelayed(check, 150)
    }
}
