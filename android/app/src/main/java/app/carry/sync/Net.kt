package app.carry.sync

import android.content.Intent
import android.content.IntentFilter
import android.net.ConnectivityManager
import android.net.NetworkCapabilities
import android.net.wifi.WifiManager
import android.os.BatteryManager
import android.os.Build

/** What this phone is connected with. For the log, for the laptop, and to tell why something is slow. */
object Net {
    private val wm get() = Link.app.getSystemService(WifiManager::class.java)
    private val cm get() = Link.app.getSystemService(ConnectivityManager::class.java)

    @Suppress("DEPRECATION")
    fun onWifi() = cm.allNetworks.any { cm.getNetworkCapabilities(it)?.hasTransport(NetworkCapabilities.TRANSPORT_WIFI) == true }

    fun band(mhz: Int) = when { mhz <= 0 -> "unknown band"; mhz < 3000 -> "2.4 GHz"; mhz < 5925 -> "5 GHz"; else -> "6 GHz" }

    @Suppress("DEPRECATION")
    /** Small things don't bother with the cable. The same number as in the core's cable.rs. */
    fun brief(bytes: Long = 0) = if (Cable.on && bytes > 200_000) "the cable" else if (Direct.on) "the hotspot" else if (onWifi()) "Wi-Fi ${band(wm.connectionInfo.frequency)}" else "no Wi-Fi"

    @Suppress("DEPRECATION")
    fun full(): String {
        if (!onWifi()) return "not on Wi-Fi"
        val i = wm.connectionInfo
        val f = i.frequency
        val ch = when { f == 2484 -> 14; f in 2400..2500 -> (f - 2407) / 5; f in 5000..5924 -> (f - 5000) / 5; else -> 0 }
        return "${band(f)}, channel $ch, signal ${i.rssi} dBm, link ${i.txLinkSpeedMbps} up ${i.rxLinkSpeedMbps} down Mbps"
    }

    @Suppress("DEPRECATION")
    fun signal() = "${wm.connectionInfo.rssi} dBm"

    /** The router's address on this Wi-Fi. */
    fun router(): String? {
        @Suppress("DEPRECATION")
        val n = cm.allNetworks.find { val c = cm.getNetworkCapabilities(it); c?.hasTransport(NetworkCapabilities.TRANSPORT_WIFI) == true && c.hasCapability(NetworkCapabilities.NET_CAPABILITY_INTERNET) } ?: return null
        return cm.getLinkProperties(n)?.routes?.firstOrNull { it.isDefaultRoute && it.gateway is java.net.Inet4Address }?.gateway?.hostAddress
    }

    /** What this phone's Wi-Fi can do at all. */
    fun abilities(): String {
        val v = Build.VERSION.SDK_INT
        return "5 GHz=${wm.is5GHzBandSupported} Wi-Fi Direct=${wm.isP2pSupported} hotspot beside Wi-Fi=${if (v >= 30) wm.isStaApConcurrencySupported else "?"} two Wi-Fis at once=${if (v >= 31) wm.isStaConcurrencyForLocalOnlyConnectionsSupported else "?"}"
    }

    /** What the USB port says, without needing any permission. */
    class Usb(val power: Boolean, val data: Boolean, val files: Boolean, val open: Boolean) {
        override fun toString() = if (!power && !data) "nothing plugged in" else "power=$power data=$data files=$files allowed=$open"
    }

    fun usb(): Usb {
        val s = Link.app.registerReceiver(null, IntentFilter("android.hardware.usb.action.USB_STATE"))
        val b = Link.app.registerReceiver(null, IntentFilter(Intent.ACTION_BATTERY_CHANGED))
        fun x(k: String) = s?.getBooleanExtra(k, false) == true
        val power = b?.getIntExtra(BatteryManager.EXTRA_PLUGGED, 0) == BatteryManager.BATTERY_PLUGGED_USB
        return Usb(power, x("connected"), x("mtp"), x("unlocked"))
    }

    /** Null when there's nothing the person can do. */
    fun cableTip(u: Usb): Pair<String, String>? = when {
        Cable.on -> null
        u.data && !(u.files && u.open) -> "Use the cable for files" to "It's plugged in, but only charging. Pull down your notifications, tap the USB one, and pick Transferring files. If Android asks to allow access to phone data, press Allow."
        u.data && Cable.problem != null -> "The cable isn't used yet" to "${Cable.problem}"
        u.power && !u.data -> "This cable only charges" to "If the other end is your laptop, no data comes through. Try another cable or another port."
        else -> null
    }
}
