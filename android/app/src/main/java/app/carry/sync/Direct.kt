package app.carry.sync

import android.Manifest
import android.annotation.SuppressLint
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.content.pm.PackageManager
import android.net.NetworkInfo
import android.net.wifi.p2p.WifiP2pConfig
import android.net.wifi.p2p.WifiP2pManager
import android.os.Build
import android.os.Looper

/**
 * Joins the laptop's hotspot while files move, and leaves right after.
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
    private var test = false
    private var goal: WifiP2pConfig? = null
    private var again = 0

    /** Android's own word on how the joining goes. */
    private val news = object : BroadcastReceiver() {
        @SuppressLint("MissingPermission")
        @Suppress("DEPRECATION")
        override fun onReceive(c: Context, i: Intent) {
            if (laptop == null || i.action != WifiP2pManager.WIFI_P2P_CONNECTION_CHANGED_ACTION) return
            val n = i.getParcelableExtra<NetworkInfo>(WifiP2pManager.EXTRA_NETWORK_INFO) ?: return
            Trail.once("p2p", "direct link: Android says ${n.detailedState}${n.reason?.let { r -> ", $r" } ?: ""}")
            // It looks for about ten seconds. A hotspot that has only just started is easily missed the first time.
            val c0 = ch; val g = goal
            if (n.detailedState == NetworkInfo.DetailedState.FAILED && c0 != null && g != null && again++ < 1) {
                Link.main.postDelayed({
                    if (ch === c0 && !on) {
                        Trail.add("direct link: once more")
                        m.connect(c0, g, null)
                    }
                }, 1000)
            }
        }
    }
    private var listening = false

    /** Joined and in use for files. */
    @Volatile var on = false
        private set

    private fun no(why: String) {
        Trail.add("direct link: $why")
        leave()
        Link.work.post { Link.tell(obj("k" to "direct_no", "why" to why)) }
    }

    @SuppressLint("MissingPermission")
    fun join(from: String, ssid: String, pass: String, port: Int, five: Boolean, check: Boolean = false) = Link.main.post {
        if (!Link.prefs.getBoolean("direct", true)) return@post no("switched off on the phone")
        if (!allowed) return@post no("the phone hasn't allowed nearby devices")
        val p2p = m ?: return@post no("this phone has no Wi-Fi Direct")
        leave()
        test = check
        wifiBefore = Net.onWifi()
        Trail.add("direct link: joining the laptop's hotspot${if (five) ", meant to be on 5 GHz" else ""}, phone on ${Net.full()}")
        Trail.forget("p2p")
        if (!listening) {
            listening = true
            Link.app.registerReceiver(news, IntentFilter(WifiP2pManager.WIFI_P2P_CONNECTION_CHANGED_ACTION))
        }
        laptop = from
        val c = p2p.initialize(Link.app, Looper.getMainLooper()) { if (laptop != null) lost("Android closed it") } ?: return@post no("Wi-Fi Direct wouldn't start")
        ch = c
        val conf = runCatching {
            WifiP2pConfig.Builder().setNetworkName(ssid).setPassphrase(pass).setGroupOperatingBand(WifiP2pConfig.GROUP_OWNER_BAND_AUTO) // Windows may well have put it on the other band than it was asked for.
                .enablePersistentMode(false).build()
        }.getOrElse { return@post no("bad hotspot details") }
        tries = 0; again = 0; goal = conf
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
                if (++tries > 34) lookAround(c) else Link.main.postDelayed({ check(port) }, 700)
                return@requestConnectionInfo
            }
            if (wifiBefore && !Net.onWifi()) return@requestConnectionInfo no("joining it dropped the Wi-Fi")
            val id = laptop ?: return@requestConnectionInfo
            m.requestGroupInfo(c) { g ->
                if (ch !== c) return@requestGroupInfo
                val mhz = g?.frequency ?: 0
                Trail.add("direct link: joined on ${Net.band(mhz)} after ${tries * 0.7} s")
                Link.work.post {
                    // Joined isn't reached yet. A firewall can still be in the way.
                    val t = System.nanoTime()
                    val e = runCatching { java.net.Socket().use { it.connect(java.net.InetSocketAddress(a, port), 5000) } }.exceptionOrNull()
                    if (ch !== c) return@post
                    if (e != null) return@post Link.main.post { no("joined the hotspot, but the laptop didn't answer over it") }.let {}
                    Trail.add("direct link: the laptop answers in ${(System.nanoTime() - t) / 1_000_000} ms")
                    on = true
                    // The laptop first, so it knows to wait for us.
                    Link.tell(obj("k" to "direct_ok", "mhz" to mhz, "test" to test, "ip" to own(a)))
                    if (!test) { runCatching { Core.ask(obj("do" to "fast", "id" to id, "addr" to "$a:$port")) }; Screen.rerouted() }
                }
            }
        }
    }

    /** This phone's own address in the laptop's hotspot: the one next to the laptop's. */
    private fun own(laptop: String?): String? = runCatching {
        val net = laptop!!.substringBeforeLast('.')
        java.net.NetworkInterface.getNetworkInterfaces().toList().flatMap { it.inetAddresses.toList() }.mapNotNull { it.hostAddress }.firstOrNull { it.substringBeforeLast('.') == net && it != laptop }
    }.getOrNull()

    /** Not joined. Is the laptop there at all, as far as Wi-Fi Direct goes? That tells which side to look at. */
    @SuppressLint("MissingPermission")
    private fun lookAround(c: WifiP2pManager.Channel) {
        m.cancelConnect(c, null)
        val name = Link.laptops.find { it.id == laptop }?.name
        m.discoverPeers(c, object : WifiP2pManager.ActionListener {
            override fun onSuccess() {
                Link.main.postDelayed({
                    if (ch === c) m.requestPeers(c) { l ->
                        if (ch !== c) return@requestPeers
                        val p = l?.deviceList ?: emptyList()
                        val it = p.find { d -> d.deviceName.equals(name, true) }
                        Trail.add("direct link: sees ${p.size} Wi-Fi Direct devices, ${p.count { d -> d.isGroupOwner }} of them with a group, the laptop ${if (it == null) "not among them" else "among them, group=${it.isGroupOwner}"}")
                        m.stopPeerDiscovery(c, null)
                        no(if (it == null) "couldn't find the laptop's hotspot" else "found the laptop, but couldn't get into its hotspot")
                    }
                }, 6000)
            }
            override fun onFailure(r: Int) { Trail.add("direct link: couldn't look around (code $r)"); no("couldn't reach the laptop's hotspot") }
        })
    }

    fun lost(why: String) {
        Trail.add("direct link lost: $why")
        val id = laptop
        leave()
        Link.work.post {
            if (id != null && !Cable.on) runCatching { Core.ask(obj("do" to "fast", "id" to id)) }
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
        if (listening) { listening = false; runCatching { Link.app.unregisterReceiver(news) } }
        if (c != null) runCatching {
            m.cancelConnect(c, null)
            m.removeGroup(c, null)
            Link.main.postDelayed({ runCatching { c.close() } }, 1500)
        }
        if (id != null) Link.work.post { if (!Cable.on) runCatching { Core.ask(obj("do" to "fast", "id" to id)) }; Screen.rerouted() }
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

    @Synchronized
    fun forget(about: String) { said.remove(about) }

    /** Only when it's different from the last time under this name. */
    @Synchronized
    fun once(about: String, s: String) { if (said.put(about, s) != s) add(s) }

    @Synchronized
    fun text() = "Yeet ${Link.app.packageManager.getPackageInfo(Link.app.packageName, 0).versionName}, Android ${Build.VERSION.RELEASE}, ${Build.MODEL}\nWi-Fi now: ${Net.full()}\nUSB now: ${Net.usb()}\nAllowed: photos=${Shots.allowed(Link.app)} some=${Shots.onlySome(Link.app)} hotspot=${Direct.allowed} notifications=${Notes.allowed(Link.app)} copy=${watching(Link.app)} control=${Control.on} calls=${Calls.allowed}\n" + lines.joinToString("\n")
}
