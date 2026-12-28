package app.carry.sync

import androidx.compose.runtime.getValue
import androidx.compose.runtime.setValue
import java.io.File

/**
 * The phone's end of the cable. The laptop reaches this folder the way Explorer reaches photos,
 * once the person has pressed Allow. Only sealed packs ever lie in it.
 */
object Cable {
    @Volatile var on = false
        private set
    /** What the laptop says is in the way, in words for a person. */
    var problem by androidx.compose.runtime.mutableStateOf<String?>(null)

    /** Tell the laptop what the port looks like, so either side can say what's missing. */
    fun report() {
        val u = Net.usb()
        Trail.once("usb", "usb: $u")
        if (!u.data) problem = null
        Link.tell(obj("k" to "usb", "power" to u.power, "data" to u.data, "files" to u.files, "open" to u.open))
    }

    /** Our own folder in Android/media: ours to read whoever wrote into it, and visible over USB. */
    private fun dir(): File? = Link.app.externalMediaDirs.firstOrNull()?.let { File(it, "cable") }

    /** Leaves our id where the laptop can find it. Call off the main thread, with the core running. */
    fun prepare(me: String) {
        val d = dir() ?: return
        runCatching {
            d.mkdirs()
            File(d, ".nomedia").createNewFile()
            val mark = File(d, "id-" + me.take(16))
            d.listFiles()?.filter { it.name.startsWith("id-") && it != mark }?.forEach { it.delete() }
            if (!mark.exists()) mark.writeText("Yeet uses this folder while your phone is on a cable.")
        }.onFailure { Trail.add("cable folder: ${it.message}") }
    }

    fun offer() { if (dir()?.isDirectory == true) Link.tell(obj("k" to "can_cable")) else Trail.add("cable: this phone gives no folder for it"); report() }

    /** The laptop left a test file. If we can read it, files go this way. */
    fun begin(from: String, test: String) {
        Trail.add("cable: the laptop found this phone")
        val d = dir() ?: return no("no folder")
        if (!Regex("pack-[0-9a-f]{16}").matches(test)) return
        val f = File(d, test)
        var ok = false
        for (i in 0 until 10) {
            ok = runCatching { f.readText() == "hello" }.getOrDefault(false)
            if (ok) break
            Thread.sleep(200)
        }
        if (!ok) return no("the test file ${if (f.exists()) "can't be read" else "isn't there"}")
        Direct.leave()
        runCatching { Core.ask(obj("do" to "cable", "id" to from, "dir" to d.path)) }.onFailure { return no(it.message ?: "refused") }
        on = true
        problem = null
        Link.main.post { Link.usbTick++ }
        Trail.add("cable on")
        Link.tell(obj("k" to "cable_ok"))
    }

    /** The laptop timed writing these. Time reading them and our own storage, and leave nothing behind. */
    fun check(names: List<String>) = Thread {
        val d = dir() ?: return@Thread
        val said = mutableListOf<String>()
        val b = ByteArray(1 shl 20)
        for (n in names.filter { Regex("pack-[0-9a-f]{16}").matches(it) }) {
            val f = File(d, n)
            val t = System.currentTimeMillis()
            var got = 0L
            runCatching { f.inputStream().use { while (true) { val r = it.read(b); if (r < 0) break; got += r } } }
            val ms = System.currentTimeMillis() - t
            f.delete()
            said += "read ${got shr 20} MB in $ms ms"
        }
        val f = File(d, "speed-test")
        val t = System.currentTimeMillis()
        val ok = runCatching {
            java.io.FileOutputStream(f).use { o -> repeat(64) { o.write(b) }; o.fd.sync() }
        }.isSuccess
        val ms = System.currentTimeMillis() - t
        f.delete()
        said += if (ok) "wrote 64 MB to its own storage in $ms ms" else "couldn't write to its own storage"
        val s = "check, cable: ${said.joinToString()}, ${d.usableSpace shr 20} MB free"
        Trail.add(s)
        Link.work.post { Link.tell(obj("k" to "said", "text" to s)) }
    }.start()

    fun lost(why: String) { no(why) }

    private fun no(why: String) {
        on = false
        Trail.add("cable: $why")
        Link.tell(obj("k" to "cable_no", "why" to why))
    }

    fun end(id: String) {
        if (!on) return
        on = false
        Trail.add("cable off")
        runCatching { Core.ask(obj("do" to "fast", "id" to id)) }
    }
}
