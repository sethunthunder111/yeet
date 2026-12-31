package app.carry.sync

import android.Manifest
import android.app.Notification
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.RemoteInput
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.graphics.Bitmap
import android.graphics.Canvas
import android.net.nsd.NsdManager
import android.net.nsd.NsdServiceInfo
import android.provider.Settings
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import org.json.JSONArray
import java.io.ByteArrayOutputStream
import java.net.InetSocketAddress
import java.net.NetworkInterface
import java.net.Socket
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit

/**
 * The phone's half of app windows. The laptop does the work, over Android's own debugging link.
 * This side only says where that listens, and passes on the pairing code typed into its notification.
 */
object Mirror {
    /** The person is setting this up right now, so the steps are on the screen. */
    var setup by mutableStateOf(false)
    private const val SWITCH = "adb_wifi_enabled"
    private const val NOTE = 8
    private val cr get() = Link.app.contentResolver
    private val nsd by lazy { Link.app.getSystemService(NsdManager::class.java) }
    private val one = Any()

    /** Allowed once from the laptop, if the person asked for it there. */
    private val maySwitch get() = Link.app.checkSelfPermission(Manifest.permission.WRITE_SECURE_SETTINGS) == PackageManager.PERMISSION_GRANTED
    fun developer() = runCatching { Settings.Global.getInt(cr, Settings.Global.DEVELOPMENT_SETTINGS_ENABLED, 0) == 1 }.getOrDefault(false)
    private fun isOn() = runCatching { Settings.Global.getInt(cr, SWITCH, 0) == 1 }.getOrDefault(false)

    /** The laptop wants to open a window: where does debugging listen? */
    fun want() = Thread {
        synchronized(one) {
            if (!Net.onWifi()) return@synchronized answer(0, "wifi")
            var mine = false
            if (maySwitch && !isOn()) {
                mine = runCatching { Settings.Global.putInt(cr, SWITCH, 1) }.getOrDefault(false)
                // Remembered on disk, so it still goes off after a crash.
                if (mine) Link.prefs.edit().putBoolean("adb_mine", true).apply()
                Trail.add("windows: switched wireless debugging on: $mine")
            }
            // A network it hasn't seen makes Android ask first, so leave the person a moment.
            val p = look("_adb-tls-connect._tcp", if (mine) 13_000 else 6_000)
            Trail.add("windows: debugging ${if (p == null) "not found" else "found"}")
            answer(p ?: 0, if (p == null) "debugging" else "")
        }
    }.start()

    private fun answer(port: Int, why: String) { Link.work.post { Link.tell(obj("k" to "adb", "port" to port, "why" to why, "switch" to maySwitch)) } }

    /** No window is open any more. Off again, but only if it was us who switched it on. */
    fun done() {
        if (!Link.prefs.getBoolean("adb_mine", false)) return
        Link.prefs.edit().putBoolean("adb_mine", false).apply()
        if (maySwitch) runCatching { Settings.Global.putInt(cr, SWITCH, 0) }
        Trail.add("windows: switched wireless debugging off again")
    }

    /** Android announces the port on the local network. Ours is the one at our own address that lets us knock. */
    private fun look(type: String, ms: Long, stop: () -> Boolean = { false }): Int? {
        val mine = runCatching { NetworkInterface.getNetworkInterfaces().toList().flatMap { it.inetAddresses.toList() }.map { it.hostAddress?.substringBefore('%') }.toSet() }.getOrDefault(emptySet())
        val done = CountDownLatch(1)
        var port: Int? = null
        val todo = java.util.concurrent.LinkedBlockingQueue<NsdServiceInfo>()
        val l = object : NsdManager.DiscoveryListener {
            override fun onStartDiscoveryFailed(t: String, e: Int) { Trail.add("windows: can't look for debugging, code $e"); done.countDown() }
            override fun onStopDiscoveryFailed(t: String, e: Int) {}
            override fun onDiscoveryStarted(t: String) {}
            override fun onDiscoveryStopped(t: String) {}
            override fun onServiceLost(s: NsdServiceInfo) {}
            override fun onServiceFound(s: NsdServiceInfo) { todo.add(s) }
        }
        nsd.discoverServices(type, NsdManager.PROTOCOL_DNS_SD, l)
        val end = System.currentTimeMillis() + ms
        while (System.currentTimeMillis() < end && done.count > 0 && port == null && !stop()) {
            // One at a time: Android refuses a second question while the first is open.
            val s = todo.poll(250, TimeUnit.MILLISECONDS) ?: continue
            val got = CountDownLatch(1)
            var r: NsdServiceInfo? = null
            @Suppress("DEPRECATION")
            runCatching {
                nsd.resolveService(s, object : NsdManager.ResolveListener {
                    override fun onResolveFailed(s: NsdServiceInfo, e: Int) { got.countDown() }
                    override fun onServiceResolved(s: NsdServiceInfo) { r = s; got.countDown() }
                })
            }
            got.await(4, TimeUnit.SECONDS)
            @Suppress("DEPRECATION")
            val h = r?.host?.hostAddress?.substringBefore('%')
            val p = r?.port ?: 0
            if (h in mine && p > 0 && runCatching { Socket().use { it.connect(InetSocketAddress("127.0.0.1", p), 800) } }.isSuccess) port = p
            else if (System.currentTimeMillis() < end) todo.add(s) // Announced before it's ready, now and then.
        }
        runCatching { nsd.stopServiceDiscovery(l) }
        return port
    }

    // ---- making the laptop known to the phone, once ----

    @Volatile private var pairing = 0
    @Volatile private var port = 0

    /** Watch for Android's "Pair device with pairing code" box, and ask for the code in a notification next to it. */
    fun begin() {
        setup = true
        val turn = ++pairing
        Thread {
            val end = System.currentTimeMillis() + 10 * 60_000
            while (turn == pairing && setup && System.currentTimeMillis() < end) {
                val p = look("_adb-tls-pairing._tcp", 20_000) { turn != pairing || !setup } ?: continue
                if (p != port) { port = p; Trail.add("windows: the pairing box is open"); ask("Type the six digits here", "They're in the box you just opened. Leave it open.") }
                Thread.sleep(2000)
            }
            if (turn == pairing) nm.cancel(NOTE)
        }.start()
    }

    fun cancel() { setup = false; pairing++; port = 0; nm.cancel(NOTE) }

    private val nm get() = Link.app.getSystemService(NotificationManager::class.java)

    private fun note(title: String, text: String) = Notification.Builder(Link.app, LinkService.CODE).setSmallIcon(R.drawable.ic_ball).setContentTitle(title).setContentText(text).setStyle(Notification.BigTextStyle().bigText(text))

    private fun ask(title: String, text: String) {
        val back = PendingIntent.getBroadcast(Link.app, NOTE, Intent(Link.app, CodeReceiver::class.java), PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_MUTABLE)
        val a = Notification.Action.Builder(null, "Type the code", back).addRemoteInput(RemoteInput.Builder("code").setLabel("Six digits").build()).build()
        nm.notify(NOTE, note(title, text).addAction(a).build())
    }

    fun code(typed: String) {
        val c = typed.filter(Char::isDigit)
        if (c.length != 6) return ask("The code has six digits", "It's in the box on your screen. Leave that open.")
        if (!Link.online) return ask("Your laptop isn't connected", "Open Yeet on it, then type the code again.")
        nm.notify(NOTE, note("One moment", "Your laptop is trying the code.").setProgress(0, 0, true).build())
        Link.work.post { Link.tell(obj("k" to "adb_code", "port" to port, "code" to c)) }
    }

    fun paired(ok: Boolean, why: String) {
        port = 0
        if (ok) {
            setup = false; pairing++
            nm.notify(NOTE, note("That's done", "Pick an app in Yeet on your laptop and it opens there.").setAutoCancel(true).setTimeoutAfter(60_000).build())
        } else ask("That didn't work", why.ifBlank { "Open the box again and type the new code." })
    }

    // ---- which apps there are ----

    @Suppress("DEPRECATION")
    fun apps(have: String) = Thread {
        runCatching {
            val pm = Link.app.packageManager
            val all = pm.queryIntentActivities(Intent(Intent.ACTION_MAIN).addCategory(Intent.CATEGORY_LAUNCHER), 0)
                .distinctBy { it.activityInfo.packageName }.filter { it.activityInfo.packageName != Link.app.packageName }
                .map { it to it.loadLabel(pm).toString().take(60) }.sortedBy { it.second.lowercase() }.take(400)
            val now = all.map { (r, n) -> r.activityInfo.packageName + n + runCatching { pm.getPackageInfo(r.activityInfo.packageName, 0).lastUpdateTime }.getOrDefault(0) }.hashCode().toString()
            if (now == have) return@runCatching
            val out = ByteArrayOutputStream()
            val list = JSONArray()
            for ((r, n) in all) {
                val i = runCatching {
                    val b = Bitmap.createBitmap(72, 72, Bitmap.Config.ARGB_8888)
                    r.loadIcon(pm).apply { setBounds(0, 0, 72, 72) }.draw(Canvas(b))
                    ByteArrayOutputStream().also { b.compress(Bitmap.CompressFormat.PNG, 100, it) }.toByteArray()
                }.getOrDefault(ByteArray(0))
                out.write(i)
                list.put(obj("pkg" to r.activityInfo.packageName, "name" to n, "len" to i.size))
            }
            Link.work.post { Link.tell(obj("k" to "apps", "tag" to now, "list" to list), out.toByteArray()) }
        }.onFailure { Trail.add("windows: can't list apps: ${it.javaClass.simpleName}") }
    }.start()
}

class CodeReceiver : BroadcastReceiver() {
    override fun onReceive(c: Context, i: Intent) {
        Mirror.code(RemoteInput.getResultsFromIntent(i)?.getCharSequence("code")?.toString() ?: return)
    }
}
