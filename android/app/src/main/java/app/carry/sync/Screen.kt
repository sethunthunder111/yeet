package app.carry.sync

import android.annotation.SuppressLint
import android.app.KeyguardManager
import android.app.Notification
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.content.Context
import android.content.Intent
import android.content.pm.ServiceInfo
import android.graphics.Point
import android.hardware.display.DisplayManager
import android.hardware.display.VirtualDisplay
import android.media.MediaCodec
import android.media.MediaCodecInfo
import android.media.MediaFormat
import android.media.projection.MediaProjection
import android.media.projection.MediaProjectionManager
import android.os.Build
import android.os.Bundle
import android.os.Handler
import android.os.HandlerThread
import android.os.IBinder
import android.os.PowerManager
import android.os.SystemClock
import android.view.Display
import androidx.activity.ComponentActivity
import androidx.activity.result.contract.ActivityResultContracts
import org.json.JSONObject

/**
 * Shows one app, or the whole screen, on the laptop. Android asks the person every single time and lets them
 * pick what is shown. It ends when the phone locks. The picture goes over a connection of its own, and what the
 * laptop's mouse and keyboard do comes back over it, to [Control].
 */
object Screen {
    private val app get() = Link.app
    private val h by lazy { Handler(HandlerThread("yeet-screen", android.os.Process.THREAD_PRIORITY_DISPLAY).apply { start() }.looper) }
    private val nm get() = app.getSystemService(NotificationManager::class.java)
    private const val NOTE = 9

    private var laptop: String? = null
    private var mp: MediaProjection? = null
    private var vd: VirtualDisplay? = null
    private var codec: MediaCodec? = null
    private var w = 0
    private var hgt = 0
    /** What the picture is of, in the phone's own pixels. */
    private var real = Point()
    private var linked = false
    private var csd = ByteArray(0)

    @Volatile var running = false
        private set
    /** The laptop wants the phone's own screen dark meanwhile. */
    private var cover = false
    /** Goes up with every ask, so an old one that's still waiting for the phone to be unlocked gives up. */
    @Volatile private var turn = 0

    fun offer() { Link.tell(obj("k" to "can_screen", "control" to Control.on, "keys" to (Build.VERSION.SDK_INT >= 33))) }

    private fun say(state: String, why: String = "") { Link.work.post { Link.tell(obj("k" to "screen", "state" to state, "why" to why, "control" to Control.on, "keys" to (Build.VERSION.SDK_INT >= 33))) } }

    // ---- asking ----

    /** The laptop asks. Only Android's own question on this phone can say yes. */
    fun want(from: String, dark: Boolean) = h.post {
        laptop = from
        cover = dark
        val mine = ++turn
        fun go() {
            if (mine != turn) return
            val locked = app.getSystemService(KeyguardManager::class.java).isKeyguardLocked || !app.getSystemService(PowerManager::class.java).isInteractive
            if (locked) { h.postDelayed(::go, 700); return }
            stop("")
            val i = Intent(app, ShareScreenActivity::class.java).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
            // Android lets a background app open a window only if the person gave it a right like this one.
            asked = false
            fun note() {
                nm.notify(NOTE, Notification.Builder(app, LinkService.CODE).setSmallIcon(R.drawable.ic_ball).setContentTitle("Show an app on your laptop?").setContentText("Tap to pick which one.")
                    .setAutoCancel(true).setTimeoutAfter(90_000).setContentIntent(PendingIntent.getActivity(app, NOTE, i, PendingIntent.FLAG_IMMUTABLE)).build())
                say("tap")
            }
            if (!Control.on || runCatching { Control.instance!!.startActivity(i) }.isFailure) return note()
            say("asking")
            // Android can also drop it without a word.
            h.postDelayed({ if (mine == turn && !asked && mp == null) { Trail.add("screen: the question didn't open, so there's a notification"); note() } }, 4000)
        }
        if (app.getSystemService(KeyguardManager::class.java).isKeyguardLocked || !app.getSystemService(PowerManager::class.java).isInteractive) say("unlock")
        h.postDelayed({ if (mine == turn && mp == null) { turn++; nm.cancel(NOTE); say("off", "Nobody answered on the phone") } }, 95_000)
        go()
    }

    /** Android's question is up. */
    @Volatile var asked = false

    fun refused() = h.post { turn++; say("off", "It wasn't allowed on the phone") }

    // ---- showing ----

    private fun size(): Point = Point().also { @Suppress("DEPRECATION") app.getSystemService(DisplayManager::class.java).getDisplay(Display.DEFAULT_DISPLAY).getRealSize(it) }

    /** Called with the service in front, as Android wants it. */
    fun begin(code: Int, data: Intent) = h.post {
        turn++
        val p = runCatching { app.getSystemService(MediaProjectionManager::class.java).getMediaProjection(code, data) }.getOrNull() ?: return@post stop("Android didn't start it")
        mp = p
        p.registerCallback(object : MediaProjection.Callback() {
            override fun onStop() { if (mp === p) stop("It was ended on the phone") }
            override fun onCapturedContentResize(cw: Int, ch: Int) { if (mp === p && cw > 0 && ch > 0) shape(cw, ch) }
            override fun onCapturedContentVisibilityChanged(v: Boolean) { if (mp === p) { say(if (v) "on" else "hidden"); if (v) key() } }
        }, h)
        runCatching {
            real = size()
            make(real.x, real.y)
            vd = p.createVirtualDisplay("Yeet", w, hgt, app.resources.displayMetrics.densityDpi, DisplayManager.VIRTUAL_DISPLAY_FLAG_AUTO_MIRROR, surface, null, h)
        }.onFailure { Trail.add("screen: ${it.javaClass.simpleName} ${it.message?.take(80)}"); return@post stop("This phone couldn't start its video encoder") }
        running = true
        app.getSystemService(DisplayManager::class.java).registerDisplayListener(turned, h)
        app.registerReceiver(dark, android.content.IntentFilter(Intent.ACTION_SCREEN_OFF))
        LinkService.instance?.streaming(true)
        Control.instance?.begin()
        if (cover) Control.instance?.cover(true)
        Trail.add("screen: showing ${w}x$hgt, control=${Control.on}, phone on ${Net.full()}")
        say("on")
        open()
        h.postDelayed(::pace, 2000)
    }

    /** The cover says the power button ends it. Without a lock on the phone Android wouldn't do that by itself. */
    private val dark = object : android.content.BroadcastReceiver() {
        override fun onReceive(c: Context, i: Intent) { h.post { if (running) stop("The phone's screen was switched off") } }
    }

    /** The phone was turned. In older Androids nothing else says so. */
    private val turned = object : DisplayManager.DisplayListener {
        override fun onDisplayAdded(i: Int) {}
        override fun onDisplayRemoved(i: Int) {}
        override fun onDisplayChanged(i: Int) {
            if (i != Display.DEFAULT_DISPLAY || !running) return
            val s = size()
            if (s != real && Build.VERSION.SDK_INT < 34) shape(s.x, s.y)
        }
    }

    private var surface: android.view.Surface? = null

    private fun shape(cw: Int, ch: Int) {
        if (real.x == cw && real.y == ch && codec != null) return
        real = Point(cw, ch)
        val old = codec
        runCatching {
            make(cw, ch)
            vd?.resize(w, hgt, app.resources.displayMetrics.densityDpi)
            vd?.surface = surface
        }.onFailure { Trail.add("screen: new shape: ${it.javaClass.simpleName}"); return stop("This phone couldn't start its video encoder") }
        old?.let { runCatching { it.stop() }; it.release() }
        Trail.add("screen: now ${w}x$hgt")
    }

    /** An encoder for a picture of this shape, at most 1600 long. Encoders want even steps. */
    private fun make(cw: Int, ch: Int) {
        val f = minOf(1f, 1600f / maxOf(cw, ch))
        w = ((cw * f).toInt() + 8) / 16 * 16
        hgt = ((ch * f).toInt() + 8) / 16 * 16
        val c = MediaCodec.createEncoderByType(MediaFormat.MIMETYPE_VIDEO_AVC)
        val m = MediaFormat.createVideoFormat(MediaFormat.MIMETYPE_VIDEO_AVC, w, hgt).apply {
            setInteger(MediaFormat.KEY_COLOR_FORMAT, MediaCodecInfo.CodecCapabilities.COLOR_FormatSurface)
            setInteger(MediaFormat.KEY_BIT_RATE, rate)
            setInteger(MediaFormat.KEY_FRAME_RATE, 60)
            setInteger(MediaFormat.KEY_I_FRAME_INTERVAL, 10)
            setInteger(MediaFormat.KEY_PRIORITY, 0)
            // A still picture gets sharp soon after it stops moving.
            setLong(MediaFormat.KEY_REPEAT_PREVIOUS_FRAME_AFTER, 100_000)
            if (Build.VERSION.SDK_INT >= 30) setInteger(MediaFormat.KEY_LATENCY, 1)
            setInteger(MediaFormat.KEY_MAX_B_FRAMES, 0)
        }
        c.setCallback(object : MediaCodec.Callback() {
            override fun onInputBufferAvailable(c: MediaCodec, i: Int) {}
            override fun onOutputFormatChanged(c: MediaCodec, f: MediaFormat) {}
            override fun onError(c: MediaCodec, e: MediaCodec.CodecException) { if (codec === c) { Trail.add("screen: encoder: ${e.diagnosticInfo}"); stop("The phone's video encoder gave up") } }
            override fun onOutputBufferAvailable(c: MediaCodec, i: Int, b: MediaCodec.BufferInfo) {
                val d = runCatching { c.getOutputBuffer(i)?.let { o -> ByteArray(b.size).also { x -> o.position(b.offset); o.get(x) } } }.getOrNull()
                runCatching { c.releaseOutputBuffer(i, false) }
                if (d == null || codec !== c || b.size == 0) return
                if (b.flags and MediaCodec.BUFFER_FLAG_CODEC_CONFIG != 0) csd = d else picture(d, b.flags and MediaCodec.BUFFER_FLAG_KEY_FRAME != 0)
            }
        }, h)
        c.configure(m, null, null, MediaCodec.CONFIGURE_FLAG_ENCODE)
        surface = c.createInputSurface()
        codec = c
        fresh = true
        c.start()
    }

    // ---- sending, no faster than it arrives ----

    private const val LEAST = 400_000
    private const val MOST = 10_000_000
    private var rate = 3_000_000
    /** Sent and not yet seen by the laptop: number and time. */
    private val away = ArrayDeque<Pair<Long, Long>>()
    private var n = 0L
    /** Something was left out, so only a complete picture makes sense next. */
    private var fresh = true
    private var skipped = 0
    private var sent = 0
    private var bytes = 0L

    private fun picture(d: ByteArray, key: Boolean) {
        if (!linked) return
        if (fresh && !key) return
        val now = SystemClock.elapsedRealtime()
        // Late already: more would only come later still.
        val late = away.firstOrNull()?.let { now - it.second > 250 } == true
        val ok = !late && runCatching { Core.ask(obj("do" to "live", "id" to laptop, "body" to obj("k" to "pic", "n" to ++n, "key" to key, "w" to w, "h" to hgt)), if (key) csd + d else d) == true }.getOrDefault(false)
        if (ok) { fresh = false; away.addLast(n to now); sent++; bytes += d.size } else { fresh = true; skipped++ }
    }

    private fun key() { runCatching { codec?.setParameters(Bundle().apply { putInt(MediaCodec.PARAMETER_KEY_REQUEST_SYNC_FRAME, 0) }) } }
    private fun rate(r: Int) {
        val x = r.coerceIn(LEAST, MOST)
        if (x != rate) { rate = x; runCatching { codec?.setParameters(Bundle().apply { putInt(MediaCodec.PARAMETER_KEY_VIDEO_BITRATE, x) }) } }
    }

    private var ticks = 0
    private fun pace() {
        if (!running) return
        if (skipped > 0) rate(rate * 6 / 10) else if (sent > 20) rate(rate * 5 / 4)
        // Never stuck waiting for a complete picture that nobody asked for.
        if (fresh && linked && away.isEmpty()) key()
        if (++ticks % 5 == 0) { Trail.add("screen: $sent pictures and $skipped left out in the last 2 s, ${bytes / 2000} KB/s, aiming at ${rate / 8000} KB/s, over ${Net.brief()}") }
        sent = 0; skipped = 0; bytes = 0
        h.postDelayed(::pace, 2000)
    }

    /** From the live connection, on the core's own thread. */
    fun live(m: JSONObject) {
        if (m.optString("k") == "seen") {
            h.post {
                val x = m.optLong("n")
                while (away.isNotEmpty() && away.first().first <= x) away.removeFirst()
                if (fresh && away.isEmpty()) key()
            }
        } else h.post { if (running) Control.instance?.press(m, real) }
    }

    private fun open() { laptop?.let { runCatching { Core.ask(obj("do" to "live_open", "id" to it)) } } }
    private var tries = 0
    fun linked(id: String, on: Boolean) = h.post {
        if (id != laptop || !running) return@post
        linked = on
        away.clear()
        fresh = true
        if (on) { tries = 0; key() } else if (++tries > 6) stop("The connection to the laptop was lost") else h.postDelayed({ if (running && !linked) open() }, 1200)
    }
    /** A hotspot came or went. Go on over what's best now. */
    fun rerouted() = h.post { if (running) open() }

    fun cover(on: Boolean) = h.post { cover = on; if (running) Control.instance?.cover(on) }
    /** The person switched control on or off in the phone's settings. */
    fun controlled() { offer(); h.post { if (running) { Control.instance?.begin(); if (cover) Control.instance?.cover(true); say("on") } } }

    /** Empty reason: something else is about to start. */
    @SuppressLint("NewApi")
    fun stop(why: String) {
        if (h.looper.thread !== Thread.currentThread()) { h.post { stop(why) }; return }
        nm.cancel(NOTE)
        val p = mp
        mp = null
        if (p == null && !running) { if (why.isNotEmpty()) say("off", why); return }
        if (running) runCatching { app.unregisterReceiver(dark) }
        running = false
        linked = false
        Control.instance?.end()
        runCatching { app.getSystemService(DisplayManager::class.java).unregisterDisplayListener(turned) }
        vd?.release(); vd = null
        codec?.let { runCatching { it.stop() }; it.release() }; codec = null
        surface?.release(); surface = null
        runCatching { p?.stop() }
        LinkService.instance?.streaming(false)
        laptop?.let { runCatching { Core.ask(obj("do" to "live_close", "id" to it)) } }
        app.stopService(Intent(app, ScreenService::class.java))
        rate = 3_000_000; tries = 0
        Trail.add("screen: ended${if (why.isEmpty()) "" else ": $why"}")
        if (why.isNotEmpty()) say("off", why)
    }
}

/** Nothing of its own to see: only there so Android can ask its question. */
class ShareScreenActivity : ComponentActivity() {
    private val ask = registerForActivityResult(ActivityResultContracts.StartActivityForResult()) { r ->
        val d = r.data
        if (r.resultCode == RESULT_OK && d != null) startForegroundService(Intent(this, ScreenService::class.java).putExtra("code", r.resultCode).putExtra("data", d)) else Screen.refused()
        finish()
    }
    override fun onCreate(b: Bundle?) {
        super.onCreate(b)
        Screen.asked = true
        if (b == null) ask.launch(getSystemService(MediaProjectionManager::class.java).createScreenCaptureIntent())
    }
}

/** Android shows screens only for an app with a notice up saying so. */
class ScreenService : Service() {
    override fun onBind(i: Intent?): IBinder? = null
    override fun onStartCommand(i: Intent?, f: Int, id: Int): Int {
        if (i?.action == "stop") { Screen.stop("It was ended on the phone"); stopSelf(); return START_NOT_STICKY }
        val end = PendingIntent.getService(this, 1, Intent(this, ScreenService::class.java).setAction("stop"), PendingIntent.FLAG_IMMUTABLE)
        val n = Notification.Builder(this, LinkService.CODE).setSmallIcon(R.drawable.ic_ball).setContentTitle("Your laptop is showing this phone").setOngoing(true).setOnlyAlertOnce(true)
            .addAction(Notification.Action.Builder(null, "Stop", end).build()).build()
        startForeground(10, n, ServiceInfo.FOREGROUND_SERVICE_TYPE_MEDIA_PROJECTION)
        @Suppress("DEPRECATION")
        val d = i?.getParcelableExtra<Intent>("data")
        if (d != null) Screen.begin(i.getIntExtra("code", 0), d) else stopSelf()
        return START_NOT_STICKY
    }
}
