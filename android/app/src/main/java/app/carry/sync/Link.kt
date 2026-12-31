package app.carry.sync

import android.app.Application
import android.content.ContentResolver
import android.content.Context
import android.content.SharedPreferences
import android.net.Uri
import android.os.Environment
import android.os.Handler
import android.os.HandlerThread
import android.os.Looper
import android.os.ParcelFileDescriptor
import android.provider.OpenableColumns
import android.provider.Settings
import android.system.Os
import android.system.OsConstants
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateListOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import org.json.JSONArray
import org.json.JSONObject
import java.io.File
import java.io.FileOutputStream

class App : Application() {
    override fun onCreate() {
        super.onCreate()
        Link.init(this)
    }
}

data class Laptop(val id: String, val name: String, val online: Boolean)

data class Move(
    val id: String, val sending: Boolean, val state: String, val name: String, val files: Int,
    val bytes: Long, val total: Long, val rate: Long, val ms: Long, val paths: List<String>, val error: String?,
) {
    val live get() = state == "moving" || state == "waiting"
    val part get() = if (total > 0) (bytes.toFloat() / total).coerceIn(0f, 1f) else if (state == "done") 1f else 0f
}

/** App-wide state and the glue between the core and Android. */
object Link {
    lateinit var app: Application
        private set
    lateinit var prefs: SharedPreferences
        private set
    val main = Handler(Looper.getMainLooper())

    /** One background thread keeps messages in order and off the core's own threads. */
    val work by lazy { Handler(HandlerThread("yeet-work").apply { start() }.looper) }

    var laptops by mutableStateOf(listOf<Laptop>())
        private set
    val moves = mutableStateListOf<Move>()
    var pairing by mutableStateOf(false)
    var pairError by mutableStateOf<String?>(null)
    var usbTick by androidx.compose.runtime.mutableIntStateOf(0)
    var said by mutableStateOf<String?>(null)
    @Volatile private var started = false

    val online get() = laptops.any { it.online }

    fun init(a: Application) {
        app = a
        prefs = a.getSharedPreferences("settings", Context.MODE_PRIVATE)
    }

    fun folder() = File(Environment.getExternalStoragePublicDirectory(Environment.DIRECTORY_DOWNLOADS), app.getString(R.string.app_name))

    @Synchronized
    fun start() {
        if (started) return
        val name = Settings.Global.getString(app.contentResolver, Settings.Global.DEVICE_NAME) ?: android.os.Build.MODEL
        Core.ask(obj("do" to "start", "data" to File(app.filesDir, "device").path, "out" to folder().path, "name" to name))
        started = true
        runCatching { Cable.prepare((Core.ask(obj("do" to "status")) as JSONObject).getString("id")) }
        refresh()
    }

    @Synchronized
    fun stop() {
        if (!started) return
        started = false
        Core.ask(obj("do" to "shutdown"))
        main.post { laptops = laptops.map { it.copy(online = false) } }
    }

    fun refresh() {
        val s = runCatching { Core.ask(obj("do" to "status")) as JSONObject }.getOrNull() ?: return
        val p = s.getJSONArray("peers")
        val list = (0 until p.length()).map { p.getJSONObject(it) }.map { Laptop(it.getString("id"), it.getString("name"), it.getBoolean("online")) }
        main.post { laptops = list; LinkService.instance?.show() }
    }

    fun tell(body: JSONObject, blob: ByteArray? = null): Boolean =
        started && runCatching { Core.ask(obj("do" to "app", "body" to body), blob) == true }.getOrDefault(false)

    fun say(text: String) = main.post { said = text }

    fun join(uri: String?, code: String?) {
        pairError = null
        pairing = true
        LinkService.start(app)
        work.post {
            runCatching {
                start()
                Core.ask(if (uri != null) obj("do" to "join_uri", "uri" to uri) else obj("do" to "join_code", "code" to code, "hints" to gateways()))
            }.onFailure { main.post { pairing = false; pairError = it.message } }
        }
    }

    /** If the laptop is the hotspot, it is also the gateway. */
    private fun gateways() = JSONArray().apply {
        val cm = app.getSystemService(android.net.ConnectivityManager::class.java)
        cm.getLinkProperties(cm.activeNetwork)?.routes?.filter { it.isDefaultRoute }?.mapNotNull { it.gateway?.hostAddress }?.forEach { put(it) }
    }

    // ---- events from the core ----

    fun onEvent(e: JSONObject, blob: ByteArray?) {
        work.post { runCatching { handle(e, blob) }.onFailure { android.util.Log.w("yeet", "event ${e.optString("e")}", it) } }
    }

    private fun handle(e: JSONObject, blob: ByteArray?) {
        when (e.getString("e")) {
            "online" -> { Trail.add("laptop connected, phone on ${Net.full()}"); refresh(); tellNet(); LinkService.instance?.sendBattery(true); offerDirect(); Cable.offer(); Calls.begin(); Screen.offer() }
            "route_lost" -> if (Cable.on) Cable.lost("no answer over it") else Direct.lost("no answer over it")
            "offline", "unpaired" -> {
                Trail.add(e.getString("e")); Mirror.done(); Cable.end(e.getString("id")); refresh()
                main.postDelayed({ if (!online) Direct.leave() }, 20_000)
            }
            "paired" -> { main.post { pairing = false; pairError = null }; refresh() }
            "pair_failed" -> main.post { pairing = false; pairError = e.getString("why") }
            "transfer" -> moved(e)
            "app" -> message(e.getString("id"), e.getJSONObject("body"), blob)
        }
    }

    /** Tell the laptop whether a hotspot of its own would be any use. */
    fun offerDirect() { tell(obj("k" to "can_direct", "on" to (Direct.allowed && prefs.getBoolean("direct", true)))) }

    private fun message(from: String, m: JSONObject, blob: ByteArray?) {
        when (m.optString("k")) {
            "clip" -> if (prefs.getBoolean("clipboard", true)) Clip.put(m, blob)
            "notif_dismiss" -> Notes.instance?.dismiss(m.getString("key"))
            "notif_reply" -> Notes.instance?.reply(m.getString("key"), m.optInt("i", -1), m.getString("text"))
            "direct" -> Direct.join(from, m.getString("ssid"), m.getString("pass"), m.getInt("port"), m.optBoolean("five", true), m.optBoolean("test"))
            "check" -> Check.start(m.optBoolean("up"))
            "probe" -> Check.got()
            "probe_ok" -> Check.more()
            "want_log" -> tell(obj("k" to "log", "text" to Trail.text()))
            "cable" -> Cable.begin(from, m.getString("test"))
            "cable_why" -> main.post { Cable.problem = m.optString("text").take(200).ifEmpty { null } }
            "took" -> Trail.add("laptop: ${m.optString("text").take(120)}")
            "cable_check" -> m.optJSONArray("names")?.let { a -> Cable.check((0 until minOf(a.length(), 5)).map { a.optString(it) }) }
            "cable_off" -> Cable.end(from)
            "direct_off" -> main.post { Direct.leave() }
            "screen_want" -> Screen.want(from, m.optBoolean("cover"))
            "screen_stop" -> Screen.stop("Closed on the laptop")
            "screen_cover" -> Screen.cover(m.optBoolean("on"))
            "apps_want" -> Mirror.apps(m.optString("have"))
            "adb_want" -> Mirror.want()
            "adb_setup" -> { Mirror.begin(); LinkService.instance?.invite() }
            "adb_paired" -> Mirror.paired(m.optBoolean("ok"), m.optString("why").take(200))
            "adb_done" -> Mirror.done()
            "call_do" -> Calls.press(m.getString("id"), m.getString("act"))
            "ring" -> Ringer.set(m.optBoolean("on"))
        }
    }

    private val begun = HashSet<String>()
    private val noted = HashMap<String, Pair<Long, Long>>()

    private fun tellNet() { tell(obj("k" to "net", "text" to Net.full())) }

    private fun moved(e: JSONObject) {
        val p = e.getJSONArray("paths")
        val t = Move(
            e.getString("id"), e.getBoolean("sending"), e.getString("state"), e.getString("name"), e.getInt("files"),
            e.getLong("bytes"), e.getLong("total"), e.getLong("rate"), e.getLong("ms"),
            (0 until p.length()).map { p.getString(it) }, if (e.isNull("error")) null else e.getString("error"),
        )
        main.post {
            val i = moves.indexOfFirst { it.id == t.id && it.sending == t.sending }
            if (i >= 0) moves[i] = t else moves.add(0, t)
            while (moves.size > 30) moves.removeAt(moves.size - 1)
            LinkService.instance?.moving(moves.any { it.state == "moving" })
        }
        val key = t.id + t.sending
        val net = e.optString("net")
        if (t.live) {
            val (at, b) = noted[key] ?: (System.currentTimeMillis() to t.bytes).also { noted[key] = it }
            val gone = System.currentTimeMillis() - at
            if (gone >= 5000) {
                noted[key] = System.currentTimeMillis() to t.bytes
                Trail.add("${t.bytes / 1000} of ${t.total / 1000} KB, ${(t.bytes - b) / gone} KB/s, signal ${Net.signal()}${if (net.isEmpty()) "" else ", $net"}")
            }
        } else noted.remove(key)
        if (t.state == "moving" && begun.add(key)) { Trail.add("${if (t.sending) "sending" else "getting"} ${t.files} files, ${size(t.total)}, over ${Net.brief(t.total)}, phone on ${Net.full()}"); tellNet() }
        if (!t.live && begun.remove(key)) {
            val how = when (t.state) { "stopped" -> "stopped ${t.error ?: "on this phone"}"; "failed" -> "failed: ${t.error}"; else -> t.state }
            Trail.add("${if (t.sending) "sent" else "got"} ${size(t.bytes)} of ${size(t.total)} in ${t.ms / 1000} s (${size(t.bytes * 1000 / t.ms.coerceAtLeast(1))}/s), $how, at the end over ${Net.brief(t.total)}${if (net.isEmpty()) "" else ", $net"}")
        }
        if (t.state == "done" && !t.sending) LinkService.instance?.arrived(t)
    }

    // ---- sending ----

    /** Opens each file and hands it to the core, which reads it directly. Call off the main thread. */
    fun send(uris: List<Uri>) {
        val files = JSONArray()
        val fds = mutableListOf<Int>()
        try {
            for (u in uris) {
                val (name, pfd) = open(u) ?: continue
                val fd = pfd.detachFd()
                fds += fd
                files.put(obj("fd" to fd, "name" to name))
            }
            if (files.length() == 0) return say("Couldn't open that file").let {}
            start()
            Core.ask(obj("do" to "send", "files" to files, "tag" to "files"))
            fds.clear() // The core owns them now.
        } catch (e: Exception) {
            fds.forEach { runCatching { ParcelFileDescriptor.adoptFd(it).close() } }
            say(if (laptops.isEmpty()) "Pair your laptop first" else e.message ?: "Couldn't send that")
        }
    }

    private fun open(u: Uri): Pair<String, ParcelFileDescriptor>? {
        // Another app must not be able to make us send our own private files.
        if (u.scheme != ContentResolver.SCHEME_CONTENT || u.authority == "app.carry.sync.files") return null
        val r = app.contentResolver
        var name: String? = null
        runCatching {
            r.query(u, arrayOf(OpenableColumns.DISPLAY_NAME), null, null, null)?.use { if (it.moveToFirst()) name = it.getString(0) }
        }
        val n = name?.takeIf { it.isNotBlank() } ?: ("file" + (r.getType(u)?.let { android.webkit.MimeTypeMap.getSingleton().getExtensionFromMimeType(it) }?.let { ".$it" } ?: ""))
        val p = runCatching { r.openFileDescriptor(u, "r") }.getOrNull() ?: return null
        val seekable = p.statSize >= 0 && runCatching { Os.lseek(p.fileDescriptor, 0, OsConstants.SEEK_CUR) }.isSuccess
        if (seekable) return n to p
        // Cloud apps hand out a stream of unknown length. Save it first, then send that.
        val tmp = File.createTempFile("send", null, app.cacheDir)
        ParcelFileDescriptor.AutoCloseInputStream(p).use { i -> FileOutputStream(tmp).use { i.copyTo(it, 1 shl 20) } }
        val f = ParcelFileDescriptor.open(tmp, ParcelFileDescriptor.MODE_READ_ONLY)
        tmp.delete() // Stays readable through the open handle, gone afterwards.
        return n to f
    }
}
