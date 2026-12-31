package app.carry.sync

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.content.pm.ServiceInfo
import android.media.AudioAttributes
import android.media.MediaPlayer
import android.media.MediaScannerConnection
import android.media.RingtoneManager
import android.net.ConnectivityManager
import android.net.LinkProperties
import android.net.Network
import android.net.Uri
import android.net.wifi.WifiManager
import android.os.BatteryManager
import android.os.IBinder
import android.os.PowerManager
import android.app.DownloadManager
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import java.io.File

/** Keeps the link alive while the app is closed. */
class LinkService : Service() {
    companion object {
        @Volatile var instance: LinkService? = null
        private const val LINK = "link"
        private const val FILES = "files"
        private const val COPIES = "copies"
        const val CODE = "code"

        fun start(c: Context) {
            // Refused only in rare background moments; the next start works.
            runCatching { c.startForegroundService(Intent(c, LinkService::class.java)) }
        }
    }

    private val nm by lazy { getSystemService(NotificationManager::class.java) }
    private var hear: WifiManager.MulticastLock? = null
    private var wifi: WifiManager.WifiLock? = null
    private var cpu: PowerManager.WakeLock? = null
    lateinit var shots: Shots
        private set
    private var power = ""

    private val net = object : ConnectivityManager.NetworkCallback() {
        override fun onAvailable(n: Network) = nudge()
        override fun onLinkPropertiesChanged(n: Network, p: LinkProperties) = nudge()
        private fun nudge() { Link.work.post { runCatching { Core.ask(obj("do" to "nudge")) } } }
    }
    private val usb = object : BroadcastReceiver() {
        override fun onReceive(c: Context, i: Intent) { Link.main.post { Link.usbTick++ }; Link.work.post { Cable.report() } }
    }
    private val charge = object : BroadcastReceiver() {
        override fun onReceive(c: Context, i: Intent) = sendBattery(false)
    }

    override fun onBind(i: Intent?): IBinder? = null

    override fun onCreate() {
        super.onCreate()
        nm.createNotificationChannel(NotificationChannel(LINK, "Connection", NotificationManager.IMPORTANCE_MIN))
        nm.createNotificationChannel(NotificationChannel(COPIES, "Copies that stay on your phone", NotificationManager.IMPORTANCE_LOW))
        nm.createNotificationChannel(NotificationChannel(CODE, "Showing apps on the laptop", NotificationManager.IMPORTANCE_HIGH))
        nm.createNotificationChannel(NotificationChannel(FILES, "Files from your laptop", NotificationManager.IMPORTANCE_DEFAULT))
        startForeground(1, card(), ServiceInfo.FOREGROUND_SERVICE_TYPE_CONNECTED_DEVICE)
        instance = this
        shots = Shots(this)
        val w = applicationContext.getSystemService(WifiManager::class.java)
        // Without this the phone can't hear the laptop asking where it is.
        hear = w.createMulticastLock("yeet").apply { setReferenceCounted(false); acquire() }
        @Suppress("DEPRECATION")
        wifi = w.createWifiLock(WifiManager.WIFI_MODE_FULL_HIGH_PERF, "yeet").apply { setReferenceCounted(false) }
        cpu = getSystemService(PowerManager::class.java).newWakeLock(PowerManager.PARTIAL_WAKE_LOCK, "yeet:files").apply { setReferenceCounted(false) }
        getSystemService(ConnectivityManager::class.java).registerDefaultNetworkCallback(net)
        registerReceiver(usb, IntentFilter("android.hardware.usb.action.USB_STATE"))
        registerReceiver(charge, IntentFilter(Intent.ACTION_BATTERY_CHANGED))
        Link.work.post { runCatching { Link.start() }.onFailure { Link.say("Couldn't start: ${it.message}") } }
        shots.begin()
    }

    override fun onStartCommand(i: Intent?, f: Int, id: Int): Int {
        shots.begin()
        return START_STICKY
    }

    override fun onDestroy() {
        instance = null
        Screen.stop("Yeet was ended on the phone")
        streaming(false)
        Direct.leave()
        shots.end()
        unregisterReceiver(charge)
        unregisterReceiver(usb)
        getSystemService(ConnectivityManager::class.java).unregisterNetworkCallback(net)
        listOf(hear?.let { it::release }, wifi?.let { it::release }, cpu?.let { it::release }).forEach { r -> runCatching { r?.invoke() } }
        Link.work.post { Link.stop() }
        super.onDestroy()
    }

    fun show() { runCatching { nm.notify(1, card()) } }

    private fun card(): Notification {
        val l = Link.laptops.firstOrNull { it.online } ?: Link.laptops.firstOrNull()
        val m = Link.moves.firstOrNull { it.state == "moving" }
        val b = Notification.Builder(this, LINK).setSmallIcon(R.drawable.ic_ball).setOngoing(true).setShowWhen(false).setOnlyAlertOnce(true)
            .setContentIntent(PendingIntent.getActivity(this, 0, Intent(this, MainActivity::class.java), PendingIntent.FLAG_IMMUTABLE))
        when {
            m != null -> b.setContentTitle(if (m.sending) "Sending ${m.name}" else "Receiving ${m.name}").setContentText("${(m.part * 100).toInt()}% at ${size(m.rate)}/s").setProgress(100, (m.part * 100).toInt(), false)
            l == null -> b.setContentTitle("Not paired yet")
            l.online -> b.setContentTitle("Connected to ${l.name}").addAction(Notification.Action.Builder(null, getString(R.string.send_clipboard), Clip.intent(this)).build())
            else -> b.setContentTitle("Looking for ${l.name}")
        }
        return b.build()
    }

    private var shown = 0L
    private var wasMoving = false

    private var quick: WifiManager.WifiLock? = null

    /** While an app is shown, answers from the Wi-Fi must not wait for its little naps. */
    fun streaming(on: Boolean) = Link.main.post {
        runCatching { quick?.release() }; quick = null
        if (on) quick = applicationContext.getSystemService(WifiManager::class.java).createWifiLock(WifiManager.WIFI_MODE_FULL_LOW_LATENCY, "yeet:screen").apply { setReferenceCounted(false); acquire() }
    }

    /** Full Wi-Fi speed and an awake CPU, only while files move. */
    fun moving(on: Boolean) {
        if (on != wasMoving) {
            wasMoving = on
            if (on) { wifi?.acquire(); cpu?.acquire(6 * 3600_000L) } else { runCatching { wifi?.release(); cpu?.release() } }
            show()
        } else if (on && System.currentTimeMillis() - shown > 1000) {
            shown = System.currentTimeMillis()
            show()
        }
    }

    /** The laptop asked to set up app windows. The steps are in the app. */
    fun invite() {
        nm.notify(8, Notification.Builder(this, CODE).setSmallIcon(R.drawable.ic_ball).setContentTitle("Set up the debugging way").setContentText("Tap for the two steps on this phone.")
            .setAutoCancel(true).setTimeoutAfter(600_000).setContentIntent(PendingIntent.getActivity(this, 8, Intent(this, MainActivity::class.java), PendingIntent.FLAG_IMMUTABLE)).build())
    }

    /** Silent, but not a secret: a skipped copy looks like a broken app otherwise. */
    fun keptPrivate() {
        nm.notify(7, Notification.Builder(this, COPIES).setSmallIcon(R.drawable.ic_ball).setContentTitle("That copy stayed on your phone")
            .setContentText("The app marked it as private, like a code or a password. Tap to change that.")
            .setStyle(Notification.BigTextStyle().bigText("The app marked it as private, like a code or a password. Tap to open ${getString(R.string.app_name)} and switch on Send private copies too."))
            .setAutoCancel(true).setTimeoutAfter(120_000).setContentIntent(PendingIntent.getActivity(this, 7, Intent(this, MainActivity::class.java), PendingIntent.FLAG_IMMUTABLE)).build())
    }

    fun arrived(t: Move) {
        val files = t.paths.flatMap { p -> File(p).let { f -> if (f.isDirectory) f.walk().filter { it.isFile }.take(5000).toList() else listOf(f) } }
        // Tell the gallery and file apps about them.
        MediaScannerConnection.scanFile(this, files.map { it.path }.toTypedArray(), null, null)
        val title = if (t.files == 1) t.name else "${t.files} files"
        val id = t.id.hashCode()
        fun post(open: Intent) = nm.notify(id, Notification.Builder(this, FILES).setSmallIcon(R.drawable.ic_ball).setContentTitle(title).setContentText("Saved in Download, ${getString(R.string.app_name)}")
            .setAutoCancel(true).setContentIntent(PendingIntent.getActivity(this, id, open, PendingIntent.FLAG_IMMUTABLE)).build())
        val all = Intent(DownloadManager.ACTION_VIEW_DOWNLOADS)
        post(all)
        if (files.size == 1) MediaScannerConnection.scanFile(this, arrayOf(files[0].path), null) { _, u: Uri? ->
            if (u != null) post(Intent(Intent.ACTION_VIEW).setDataAndType(u, contentResolver.getType(u)).addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION or Intent.FLAG_ACTIVITY_NEW_TASK))
        }
    }

    fun sendBattery(always: Boolean) {
        val i = registerReceiver(null, IntentFilter(Intent.ACTION_BATTERY_CHANGED)) ?: return
        val pct = i.getIntExtra(BatteryManager.EXTRA_LEVEL, 0) * 100 / i.getIntExtra(BatteryManager.EXTRA_SCALE, 100).coerceAtLeast(1)
        val on = i.getIntExtra(BatteryManager.EXTRA_PLUGGED, 0) != 0
        if (!always && power == "$pct$on") return
        power = "$pct$on"
        Link.work.post { Link.tell(obj("k" to "battery", "pct" to pct, "charging" to on)) }
    }
}

class BootReceiver : BroadcastReceiver() {
    override fun onReceive(c: Context, i: Intent) = LinkService.start(c)
}

/** Find my phone: rings at full alarm volume, even on silent, for up to a minute. */
object Ringer {
    private var p: MediaPlayer? = null
    private var before = -1
    private val end = Runnable { set(false) }

    fun set(on: Boolean) {
        Link.main.post { apply(on) }
    }

    private fun apply(on: Boolean) {
        val a = Link.app.getSystemService(android.media.AudioManager::class.java)
        val s = android.media.AudioManager.STREAM_ALARM
        Link.main.removeCallbacks(end)
        p?.release(); p = null
        if (before >= 0) { runCatching { a.setStreamVolume(s, before, 0) }; before = -1 }
        if (on) runCatching {
            before = a.getStreamVolume(s)
            a.setStreamVolume(s, a.getStreamMaxVolume(s), 0)
            p = MediaPlayer().apply {
                setAudioAttributes(AudioAttributes.Builder().setUsage(AudioAttributes.USAGE_ALARM).build())
                setDataSource(Link.app, RingtoneManager.getDefaultUri(RingtoneManager.TYPE_RINGTONE) ?: android.provider.Settings.System.DEFAULT_ALARM_ALERT_URI)
                isLooping = true
                prepare(); start()
            }
            Link.main.postDelayed(end, 60_000)
        }
        ringing = p != null
        Link.work.post { Link.tell(obj("k" to "ringing", "on" to (p != null))) }
    }

    var ringing by mutableStateOf(false)
        private set
}

fun size(n: Long): String = when {
    n < 1000 -> "$n B"
    n < 1_000_000 -> "${n / 1000} KB"
    n < 10_000_000 -> "%.1f MB".format(n / 1e6)
    n < 1_000_000_000 -> "${n / 1_000_000} MB"
    else -> "%.2f GB".format(n / 1e9)
}
