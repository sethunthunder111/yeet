package app.carry.sync

import android.Manifest
import android.annotation.SuppressLint
import android.content.pm.PackageManager
import android.net.wifi.p2p.WifiP2pConfig
import android.net.wifi.p2p.WifiP2pManager
import android.os.Build
import android.os.Looper

/**
 * Joins the laptop's 5 GHz hotspot while big files move, and leaves right after.
 * It joins next to the normal Wi-Fi, not instead of it: if Android would have to drop
 * the Wi-Fi for it, that shows up as a failure and the files stay on the Wi-Fi.
 */
object Direct {
    val permission = if (Build.VERSION.SDK_INT >= 33) Manifest.permission.NEARBY_WIFI_DEVICES else Manifest.permission.ACCESS_FINE_LOCATION
    val allowed get() = Link.app.checkSelfPermission(permission) == PackageManager.PERMISSION_GRANTED

    private val m by lazy { Link.app.getSystemService(WifiP2pManager::class.java) }
    private var ch: WifiP2pManager.Channel? = null
    private var laptop: String? = null
    private var tries = 0
    private var wifiBefore = false

    /** Joined and in use for files. */
    @Volatile var on = false
        private set

    private fun no(why: String) {
        Trail.add("direct link: $why")
        leave()
        Link.work.post { Link.tell(obj("k" to "direct_no", "why" to why)) }
    }

    @SuppressLint("MissingPermission")
    fun join(from: String, ssid: String, pass: String, port: Int, five: Boolean) = Link.main.post {
        if (!Link.prefs.getBoolean("direct", true)) return@post no("switched off on the phone")
        if (!allowed) return@post no("the phone hasn't allowed nearby devices")
        val p2p = m ?: return@post no("this phone has no Wi-Fi Direct")
        leave()
        wifiBefore = Net.onWifi()
        Trail.add("direct link: joining the laptop's ${if (five) "5 GHz" else "2.4 GHz"} hotspot, phone on ${Net.full()}")
        laptop = from
        val c = p2p.initialize(Link.app, Looper.getMainLooper()) { if (laptop != null) lost("Android closed it") } ?: return@post no("Wi-Fi Direct wouldn't start")
        ch = c
        val conf = runCatching {
            WifiP2pConfig.Builder().setNetworkName(ssid).setPassphrase(pass).setGroupOperatingBand(WifiP2pConfig.GROUP_OWNER_BAND_AUTO.takeIf { !five } ?: WifiP2pConfig.GROUP_OWNER_BAND_5GHZ).enablePersistentMode(false).build()
        }.getOrElse { return@post no("bad hotspot details") }
        tries = 0
        p2p.connect(c, conf, object : WifiP2pManager.ActionListener {
            override fun onSuccess() { Link.main.postDelayed({ check(port) }, 700) }
            override fun onFailure(r: Int) = no("Android refused to join (code $r)")
        })
    }

    private fun check(port: Int) {
        val c = ch ?: return
        m.requestConnectionInfo(c) { i ->
            if (ch !== c) return@requestConnectionInfo
            val a = i?.groupOwnerAddress?.hostAddress
            if (i?.groupFormed != true || i.isGroupOwner || a == null) {
                if (++tries > 34) no("couldn't reach the laptop's hotspot") else Link.main.postDelayed({ check(port) }, 700)
                return@requestConnectionInfo
            }
            if (wifiBefore && !Net.onWifi()) return@requestConnectionInfo no("joining it dropped the Wi-Fi")
            val id = laptop ?: return@requestConnectionInfo
            on = true
            runCatching { m.requestGroupInfo(c) { g -> Trail.add("direct link: joined on ${Net.band(g?.frequency ?: 0)} after ${tries * 0.7} s") } }
            Link.work.post {
                // The laptop first, so it knows to wait for us.
                Link.tell(obj("k" to "direct_ok"))
                runCatching { Core.ask(obj("do" to "fast", "id" to id, "addr" to "$a:$port")) }
            }
        }
    }

    fun lost(why: String) {
        Trail.add("direct link lost: $why")
        val id = laptop
        leave()
        Link.work.post {
            if (id != null) runCatching { Core.ask(obj("do" to "fast", "id" to id)) }
            Link.tell(obj("k" to "direct_no", "why" to why))
        }
    }

    /** Safe to call any time. */
    fun leave() {
        on = false
        val c = ch
        ch = null
        val id = laptop
        laptop = null
        if (c != null) runCatching {
            m.cancelConnect(c, null)
            m.removeGroup(c, null)
            Link.main.postDelayed({ runCatching { c.close() } }, 1500)
        }
        if (id != null) Link.work.post { if (!Cable.on) runCatching { Core.ask(obj("do" to "fast", "id" to id)) } }
    }
}

/** A short log of what the connection did. Never what was in a message, a copy or a file. */
object Trail {
    private val lines = ArrayDeque<String>()

    @Synchronized
    fun add(s: String) {
        android.util.Log.i("yeet", s)
        lines.addLast(java.text.SimpleDateFormat("MM-dd HH:mm:ss", java.util.Locale.US).format(java.util.Date()) + " " + s)
        while (lines.size > 400) lines.removeFirst()
    }

    private val said = HashMap<String, String>()

    /** Only when it's different from the last time under this name. */
    @Synchronized
    fun once(about: String, s: String) { if (said.put(about, s) != s) add(s) }

    @Synchronized
    fun text() = "Yeet ${Link.app.packageManager.getPackageInfo(Link.app.packageName, 0).versionName}, Android ${Build.VERSION.RELEASE}, ${Build.MODEL}\nWi-Fi now: ${Net.full()}\nUSB now: ${Net.usb()}\nAllowed: photos=${Shots.allowed(Link.app)} some=${Shots.onlySome(Link.app)} hotspot=${Direct.allowed} notifications=${Notes.allowed(Link.app)} copy=${watching(Link.app)}\n" + lines.joinToString("\n")
}
