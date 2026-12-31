package app.carry.sync

import android.Manifest
import android.accessibilityservice.AccessibilityServiceInfo
import android.annotation.SuppressLint
import android.content.ComponentName
import android.content.Context
import android.content.Intent
import android.net.Uri
import android.os.Build
import android.os.Bundle
import android.os.PowerManager
import android.provider.Settings
import android.view.accessibility.AccessibilityManager
import androidx.activity.ComponentActivity
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.SystemBarStyle
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.isSystemInDarkTheme
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.material3.Switch
import androidx.compose.material3.SwitchDefaults
import androidx.compose.material3.Text
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.graphics.drawscope.DrawScope
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.drawscope.rotate
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.Font
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.TextUnit
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.journeyapps.barcodescanner.ScanContract
import com.journeyapps.barcodescanner.ScanOptions
import kotlin.math.PI
import kotlin.math.abs
import kotlin.math.sin

val Body = FontFamily(Font(R.font.archivo_regular, FontWeight.Normal), Font(R.font.archivo_semibold, FontWeight.SemiBold))
val Paint = FontFamily(Font(R.font.archivo_paint))

class Look(dark: Boolean) {
    val court = if (dark) Color(0xFF1D4577) else Color(0xFF2A61A6)
    val idle = if (dark) Color(0xFF2C3743) else Color(0xFF46566A)
    val apron = if (dark) Color(0xFF1B4636) else Color(0xFF2F7357)
    val panel = if (dark) Color(0xFF121A16) else Color(0xFFF2F5EE)
    val ink = if (dark) Color(0xFFE6ECE4) else Color(0xFF16241D)
    val soft = if (dark) Color(0xFF93A298) else Color(0xFF5B6B62)
    val rule = if (dark) Color(0xFF26322B) else Color(0xFFD5DDD2)
    val link = if (dark) Color(0xFF8DB9EE) else court
    val warn = if (dark) Color(0xFFF08A74) else Color(0xFFA8321F)
    val paint = Color(0xFFF4F7EF)
    val ball = Color(0xFFDCEC3F)
}
val LocalLook = staticCompositionLocalOf { Look(false) }

class MainActivity : ComponentActivity() {
    /** Bumped on return from settings, so finished steps disappear. */
    private var back by mutableIntStateOf(0)

    override fun onCreate(b: Bundle?) {
        super.onCreate(b)
        // The top is always the dark green court, whatever the theme.
        enableEdgeToEdge(statusBarStyle = SystemBarStyle.dark(android.graphics.Color.TRANSPARENT))
        LinkService.start(this)
        setContent {
            CompositionLocalProvider(LocalLook provides Look(isSystemInDarkTheme())) { Screen(back) }
        }
    }

    override fun onResume() {
        super.onResume()
        back++
        LinkService.start(this)
        Link.work.post { runCatching { Core.ask(obj("do" to "nudge")) } }
    }
}

@Composable
fun T(s: String, m: Modifier = Modifier, c: Color = LocalLook.current.ink, z: TextUnit = 15.sp, bold: Boolean = false, lines: Int = Int.MAX_VALUE, f: FontFamily = Body, align: TextAlign? = null) =
    Text(s, m, color = c, fontSize = z, lineHeight = z * if (f == Paint) 0.98f else 1.35f, fontFamily = f, fontWeight = if (bold) FontWeight.SemiBold else FontWeight.Normal, maxLines = lines, overflow = TextOverflow.Ellipsis, textAlign = align)

@Composable
fun Btn(s: String, solid: Boolean, bg: Color, m: Modifier = Modifier, on: Boolean = true, go: () -> Unit) {
    val k = LocalLook.current
    val a = if (on) 1f else 0.45f
    Box(
        m.heightIn(min = 48.dp).clip(RoundedCornerShape(4.dp)).background(if (solid) k.paint.copy(alpha = a) else bg)
            .then(if (solid) Modifier else Modifier.border(2.dp, k.paint.copy(alpha = a), RoundedCornerShape(4.dp)))
            .clickable(on, role = Role.Button, onClick = go).padding(horizontal = 18.dp),
        contentAlignment = Alignment.Center,
    ) { T(s, c = if (solid) Color(0xFF143359) else k.paint.copy(alpha = a), bold = true, lines = 1) }
}

@Composable
fun Act(s: String, go: () -> Unit) =
    T(s, Modifier.clickable(role = Role.Button, onClick = go).padding(vertical = 10.dp), LocalLook.current.link, bold = true)

@Composable
fun Screen(back: Int) {
    val k = LocalLook.current
    val laptop = Link.laptops.firstOrNull { it.online } ?: Link.laptops.firstOrNull()
    Column(Modifier.fillMaxSize().background(k.panel)) {
        Court(laptop, Modifier.fillMaxWidth().weight(if (laptop == null) 1f else 0.56f))
        if (laptop != null) Panel(laptop, back, Modifier.fillMaxWidth().weight(0.44f))
    }
    Link.said?.let { s ->
        LaunchedEffect(s) { kotlinx.coroutines.delay(4000); Link.said = null }
        Box(Modifier.fillMaxSize().navigationBarsPadding().padding(16.dp), contentAlignment = Alignment.BottomStart) {
            T(s, Modifier.clip(RoundedCornerShape(4.dp)).background(Color(0xFF16241D)).padding(16.dp, 12.dp), k.paint)
        }
    }
}

// ---- the court: laptop on the far side, this phone on the near side ----

@Composable
fun Court(l: Laptop?, m: Modifier) {
    val k = LocalLook.current
    val c = LocalContext.current
    val bg = if (l?.online == true) k.court else k.idle
    var typing by remember { mutableStateOf(false) }
    val pick = rememberLauncherForActivityResult(ActivityResultContracts.OpenMultipleDocuments()) { u -> if (u.isNotEmpty()) Link.work.post { Link.send(u) } }
    val scan = rememberLauncherForActivityResult(ScanContract()) { r -> r.contents?.let { Link.join(it, null) } }

    BoxWithConstraints(m.background(k.apron)) {
        val x = 24.dp
        val live = Link.moves.firstOrNull { it.state == "moving" }
        Box(Modifier.fillMaxSize().statusBarsPadding().then(if (l == null) Modifier.navigationBarsPadding() else Modifier).padding(vertical = 14.dp)) {
            Lines(bg, x)
            Column(Modifier.fillMaxSize().padding(horizontal = x + 18.dp)) {
                Column(Modifier.weight(1f).fillMaxWidth(), Arrangement.Center, Alignment.CenterHorizontally) {
                    T(l?.name ?: "No laptop yet", Modifier.background(bg).padding(horizontal = 10.dp), k.paint, if ((l?.name?.length ?: 0) > 14) 34.sp else 46.sp, f = Paint, lines = 2, align = TextAlign.Center)
                    T(if (l == null) "Open ${stringName()} on your laptop" else if (l.online) "Connected" else "Looking for it on your Wi-Fi", Modifier.background(bg).padding(horizontal = 10.dp, vertical = 2.dp), k.paint)
                }
                Column(Modifier.weight(1f).fillMaxWidth(), Arrangement.Center, Alignment.CenterHorizontally) {
                    when {
                        Ringer.ringing -> Btn("Stop ringing", true, bg) { Ringer.set(false) }
                        l != null -> Row(horizontalArrangement = Arrangement.spacedBy(10.dp)) {
                            Btn("Send files", true, bg) { pick.launch(arrayOf("*/*")) }
                            Btn("Send clipboard", false, bg, on = l.online) { val r = Clip.push(false); Link.say(Clip.report(r)) }
                        }
                        Link.pairing -> T("Pairing", Modifier.background(bg).padding(horizontal = 10.dp), k.paint, 34.sp, f = Paint)
                        typing -> CodeBox(bg) { typing = false; Link.join(null, it) }
                        else -> {
                            Btn("Scan the code on your laptop", true, bg) {
                                scan.launch(ScanOptions().setDesiredBarcodeFormats(ScanOptions.QR_CODE).setPrompt("").setBeepEnabled(false).setOrientationLocked(true))
                            }
                            Spacer(Modifier.height(10.dp))
                            Btn("Type it instead", false, bg) { typing = true }
                        }
                    }
                    if (l == null) Link.pairError?.let { T(it.replaceFirstChar(Char::uppercase), Modifier.padding(top = 12.dp).background(Color(0xFF10261C)).padding(12.dp, 6.dp), k.ball, align = TextAlign.Center) }
                }
            }
            Ball(live, x)
            if (live != null) Row(
                Modifier.align(Alignment.Center).clip(RoundedCornerShape(4.dp)).background(Color(0xFF10261C)).padding(16.dp, 8.dp),
                Arrangement.spacedBy(8.dp), Alignment.Bottom,
            ) {
                T("%.1f".format(live.rate / 1e6), c = k.ball, z = 38.sp, f = Paint)
                Column { T("MB/s", c = k.paint, bold = true); T("${(live.part * 100).toInt()}% of ${size(live.total)}", c = k.paint, z = 13.sp) }
            }
        }
    }
}

@Composable
private fun stringName() = LocalContext.current.getString(R.string.app_name)

@Composable
private fun Lines(bg: Color, x: Dp) {
    val k = LocalLook.current
    Canvas(Modifier.fillMaxSize().padding(horizontal = x)) {
        val t = 2.5.dp.toPx()
        drawRect(bg)
        drawRect(k.paint, style = Stroke(t))
        val side = size.width * 0.11f
        for (sx in listOf(side, size.width - side)) drawLine(k.paint, Offset(sx, 0f), Offset(sx, size.height), t)
        for (sy in listOf(size.height * .235f, size.height * .765f)) drawLine(k.paint, Offset(side, sy), Offset(size.width - side, sy), t)
        drawLine(k.paint, Offset(size.width / 2, size.height * .235f), Offset(size.width / 2, size.height * .765f), t)
    }
    Canvas(Modifier.fillMaxSize().padding(horizontal = x - 12.dp)) {
        val h = 8.dp.toPx()
        drawRect(Color.Black.copy(alpha = .22f), Offset(0f, size.height / 2 + h / 2), Size(size.width, h * .8f))
        drawRect(k.paint, Offset(0f, size.height / 2 - h / 2), Size(size.width, h))
    }
}

/** Where the ball is over the court is how far along the files are. */
@Composable
private fun Ball(t: Move?, x: Dp) {
    val k = LocalLook.current
    // Only whole steps reach the screen, so a slow flight doesn't redraw 60 times a second
    // and take processor time away from the transfer itself.
    var y by remember { mutableFloatStateOf(1f) }
    var rest by remember { mutableFloatStateOf(1f) }
    var before by remember { mutableStateOf<Move?>(null) }
    val now by rememberUpdatedState(t)
    LaunchedEffect(t?.id) {
        if (t != null) { if (before == null) y = if (t.sending) 1f else 0f; rest = if (t.sending) 0f else 1f }
        var v = 0f
        var at = y
        var last = 0L
        var done = 0L
        while (true) {
            val stop = withFrameNanos { n ->
                val dt = if (last == 0L) 0.016f else ((n - last) / 1e9f).coerceAtMost(.032f)
                last = n
                val m = now
                val goal = if (m != null) (if (m.sending) 1 - m.part else m.part) else rest
                v += ((goal - at) * 38 - v * 11) * dt
                at += v * dt
                if (abs(at - y) > .002f) y = at
                if (m == null && abs(goal - at) < .002f && abs(v) < .002f) {
                    if (rest == 1f) return@withFrameNanos true
                    // Sent: rest on their side for a moment, then roll back.
                    if (done == 0L) done = n else if (n - done > 1_300_000_000L) rest = 1f
                }
                false
            }
            before = now
            if (stop) break
        }
    }
    Canvas(Modifier.fillMaxSize()) {
        val r = 14.dp.toPx()
        val up = if (t != null || abs(rest - y) > .02f) sin(PI.toFloat() * y.coerceIn(0f, 1f)) else 0f
        val cx = size.width - x.toPx() - size.width * .055f - sin(PI.toFloat() * y) * size.width * .05f
        val cy = r + (size.height - 2 * r) * y
        drawCircle(Color(0xFF061428).copy(alpha = .38f * (1 - up * .45f)), r * (1 + up * .25f), Offset(cx + r * .3f + up * 24.dp.toPx(), cy + r * .35f + up * 28.dp.toPx()))
        ball(k, Offset(cx, cy - up * 26.dp.toPx()), r * (1 + up * .85f), y * 620)
    }
}

private fun DrawScope.ball(k: Look, c: Offset, r: Float, turn: Float) = rotate(turn, c) {
    drawCircle(k.ball, r, c)
    val p = Path().apply {
        moveTo(c.x - r * .77f, c.y - r * .6f); cubicTo(c.x - r * .3f, c.y - r * .35f, c.x - r * .3f, c.y + r * .35f, c.x - r * .77f, c.y + r * .6f)
        moveTo(c.x + r * .77f, c.y - r * .6f); cubicTo(c.x + r * .3f, c.y - r * .35f, c.x + r * .3f, c.y + r * .35f, c.x + r * .77f, c.y + r * .6f)
    }
    drawPath(p, Color(0xFFFDFFF2), style = Stroke(r * .13f))
}

@Composable
private fun CodeBox(bg: Color, go: (String) -> Unit) {
    val k = LocalLook.current
    var s by remember { mutableStateOf("") }
    val focus = remember { FocusRequester() }
    LaunchedEffect(Unit) { focus.requestFocus() }
    BasicTextField(
        s, { s = it.filter(Char::isDigit).take(6); if (s.length == 6) go(s) },
        Modifier.focusRequester(focus).background(bg).border(2.dp, k.paint, RoundedCornerShape(4.dp)).padding(18.dp, 8.dp).widthIn(min = 150.dp, max = 190.dp),
        textStyle = TextStyle(color = k.paint, fontFamily = Paint, fontSize = 44.sp, textAlign = TextAlign.Center),
        cursorBrush = SolidColor(k.ball), singleLine = true,
        keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.NumberPassword, imeAction = ImeAction.Done),
        keyboardActions = KeyboardActions { if (s.length == 6) go(s) },
    )
    T("The six numbers next to the square code", Modifier.padding(top = 8.dp).background(bg).padding(horizontal = 6.dp), k.paint, align = TextAlign.Center)
}

// ---- below the court ----

fun watching(c: Context) = c.getSystemService(AccessibilityManager::class.java)
    .getEnabledAccessibilityServiceList(AccessibilityServiceInfo.FEEDBACK_ALL_MASK).any { it.resolveInfo.serviceInfo.run { packageName == c.packageName && name == CopyWatch::class.java.name } }

@SuppressLint("BatteryLife")
@Composable
fun Panel(l: Laptop, back: Int, m: Modifier) {
    val c = LocalContext.current
    val k = LocalLook.current
    var tick by remember { mutableIntStateOf(0) }
    val ask = rememberLauncherForActivityResult(ActivityResultContracts.RequestMultiplePermissions()) { tick++; LinkService.start(c); Link.work.post { Link.offerDirect() }; Calls.begin() }
    val go = { i: Intent -> runCatching { c.startActivity(i) }.onFailure { Link.say("Couldn't open that settings page") }; Unit }
    val mine = Uri.parse("package:${c.packageName}")
    val self = Intent(Settings.ACTION_APPLICATION_DETAILS_SETTINGS, mine)

    val awake = remember(back, tick) { c.getSystemService(PowerManager::class.java).isIgnoringBatteryOptimizations(c.packageName) }
    val notes = remember(back, tick) { Notes.allowed(c) }
    val shots = remember(back, tick) { Shots.allowed(c) }
    val some = remember(back, tick) { Shots.onlySome(c) }
    val usb = remember(back, tick, Link.usbTick) { Net.usb() }
    val copies = remember(back, tick) { watching(c) }
    var tried by remember { mutableStateOf(Link.prefs.getBoolean("tried", false)) }
    var noDirect by remember { mutableStateOf(Link.prefs.getBoolean("skip_hotspot", false)) }
    var skip by remember { mutableStateOf(Link.prefs.getBoolean("skip_copy", false)) }

    LaunchedEffect(Unit) {
        if (Build.VERSION.SDK_INT >= 33 && !Link.prefs.getBoolean("asked", false)) {
            Link.prefs.edit().putBoolean("asked", true).apply()
            ask.launch(arrayOf(Manifest.permission.POST_NOTIFICATIONS))
        }
    }

    var noCalls by remember { mutableStateOf(Link.prefs.getBoolean("skip_calls", false)) }
    val calls = remember(back, tick) { Calls.allowed }
    val dev = remember(back, tick) { Mirror.developer() }
    val control = remember(back, tick) { Control.on }
    var noControl by remember { mutableStateOf(Link.prefs.getBoolean("skip_control", false)) }

    val steps = buildList<@Composable () -> Unit> {
        if (Mirror.setup && !dev) add {
            Step("The debugging way: first switch on developer options", "Open About phone, then Software information, and tap Build number seven times. Then come back here.", "Open About phone", "Not now", Mirror::cancel) { go(Intent(Settings.ACTION_DEVICE_INFO_SETTINGS)) }
        }
        if (Mirror.setup && dev) add {
            Step("The debugging way: let your laptop in", "Find Wireless debugging, switch it on and tap its name. Tap Pair device with pairing code and leave that box open. Then pull down your notifications and type the six digits into ${stringName()}'s. A laptop that's let in this way can control the whole phone while wireless debugging is on.", "Open developer options", "Not now", Mirror::cancel) { Mirror.begin(); go(Intent(Settings.ACTION_APPLICATION_DEVELOPMENT_SETTINGS)) }
        }
        if (!awake) add { Step("Stay connected with the screen off", "Without this your phone cuts the link after a while.", "Allow") { go(Intent(Settings.ACTION_REQUEST_IGNORE_BATTERY_OPTIMIZATIONS, mine)) } }
        Net.cableTip(usb)?.let { (t, w) -> add { Step(t, w, "Open settings") { go(Intent(Settings.ACTION_SETTINGS)) } } }
        if (!Direct.allowed && !noDirect) add {
            Step("Faster files over a hotspot", "Files go straight from here to your laptop over a hotspot the laptop makes, instead of through the router. Android calls this nearby devices. If the hotspot can't start, files stay on the Wi-Fi.", "Allow", "Skip", { noDirect = true; Link.prefs.edit().putBoolean("skip_hotspot", true).apply() }) { ask.launch(arrayOf(Direct.permission)) }
        }
        if (!copies && !skip) add {
            Step("Copy here, paste on the laptop", "Without this you'd have to press Send clipboard every time. Tap Turn on, open Installed apps, then ${c.getString(R.string.copy_watch_name)}, and switch it on. Android warns you because it's a strong permission: ${stringName()} gets told what you press, the text box you're in and which app is open. It only uses that to spot a copy, and keeps none of it.", "Turn on", "Skip", { skip = true; Link.prefs.edit().putBoolean("skip_copy", true).apply() }) {
                Link.prefs.edit().putBoolean("tried", true).apply(); tried = true
                go(Intent(Settings.ACTION_ACCESSIBILITY_SETTINGS))
            }
        }
        if (!shots) add { Step(if (some) "Screenshots aren't going to your laptop" else "Screenshots", if (some) "You picked only some photos, so new screenshots can't be seen. Press Allow and pick Allow all." else "Take one here, paste it on your laptop. Pick Allow all, or new ones can't be seen.", "Allow") { ask.launch(Shots.asks) } }
        if (!notes) add {
            Step("Notifications on your laptop", "Read them and reply from there.", "Turn on") {
                Link.prefs.edit().putBoolean("tried", true).apply(); tried = true
                go(Intent(Settings.ACTION_NOTIFICATION_LISTENER_DETAIL_SETTINGS).putExtra(Settings.EXTRA_NOTIFICATION_LISTENER_COMPONENT_NAME, ComponentName(c, Notes::class.java).flattenToString()))
            }
        }
        if (!control && !noControl) add {
            Step("Use this phone from the laptop", "Your laptop can show an app from here in a window. To click and type in it too, tap Turn on, open Installed apps, then ${c.getString(R.string.control_name)}, and switch it on. It's a strong permission: ${stringName()} can then tap and type here. It only does while you're showing something, and Android asks you every time before that starts.", "Turn on", "Skip", { noControl = true; Link.prefs.edit().putBoolean("skip_control", true).apply() }) {
                Link.prefs.edit().putBoolean("tried", true).apply(); tried = true
                go(Intent(Settings.ACTION_ACCESSIBILITY_SETTINGS))
            }
        }
        if (Calls.hasPhone && !calls && !noCalls) add {
            Step("Calls on your laptop", "See who's calling and answer from there. Android calls this making and managing phone calls. ${stringName()} doesn't read your call log and never calls anyone by itself.${if (notes) "" else " For the caller's name it needs notifications too."}", "Allow", "Skip", { noCalls = true; Link.prefs.edit().putBoolean("skip_calls", true).apply() }) { ask.launch(Calls.asks) }
        }
        if (tried && (!notes || (!copies && !skip) || (!control && !noControl))) add {
            Step("Greyed out or \"restricted setting\"?", "Android does that to apps from outside the Play Store. Try the switch once, then open app info, tap the three dots at the top, and pick Allow restricted settings. Now the switch works.", "App info") { go(self) }
        }
    }

    LazyColumn(m, contentPadding = WindowInsets.navigationBars.asPaddingValues()) {
        items(steps.size) { steps[it]() }
        items(Link.moves, key = { it.id + it.sending }) { MoveRow(it) }
        if (steps.isEmpty() && Link.moves.isEmpty()) item {
            T("All set. Share anything to ${stringName()} from any app, or send files above.", Modifier.padding(22.dp, 18.dp), k.soft)
        }
        item { Toggle("Sync the clipboard", "clipboard") }
        item {
            Column {
                Toggle("Send private copies too", "private", false)
                T("Login codes, passwords and anything else an app marks as private. On the laptop they stay out of the clipboard history, but anyone who can paste there can see them.", Modifier.padding(horizontal = 22.dp, vertical = 8.dp), k.soft, 14.sp)
            }
        }
        if (calls || notes) item { Toggle("Show calls on the laptop", "calls") }
        if (Direct.allowed) item { Toggle("Send files over a hotspot", "direct") }
        if (shots) item { Toggle("Send screenshots to the laptop's clipboard", "shots") }
        if (!copies && skip) item { Box(Modifier.padding(horizontal = 22.dp)) { Act("Set up copy to laptop") { skip = false; Link.prefs.edit().putBoolean("skip_copy", false).apply() } } }
        if (!control && noControl) item { Box(Modifier.padding(horizontal = 22.dp)) { Act("Set up using this phone from the laptop") { noControl = false; Link.prefs.edit().putBoolean("skip_control", false).apply() } } }
        if (Calls.hasPhone && !calls && noCalls) item { Box(Modifier.padding(horizontal = 22.dp)) { Act("Set up calls on the laptop") { noCalls = false; Link.prefs.edit().putBoolean("skip_calls", false).apply() } } }
        item {
            Box(Modifier.padding(horizontal = 22.dp)) {
                Act("Share the connection log") { go(Intent.createChooser(Intent(Intent.ACTION_SEND).setType("text/plain").putExtra(Intent.EXTRA_TEXT, Trail.text()), null)) }
            }
        }
        item {
            var sure by remember { mutableStateOf(false) }
            Box(Modifier.padding(horizontal = 22.dp)) {
                Act(if (sure) "Tap again to unpair ${l.name}" else "Unpair ${l.name}") { if (sure) Link.work.post { Core.ask(obj("do" to "unpair", "id" to l.id)) } else sure = true }
            }
        }
    }
}

@Composable
private fun Divider() = Box(Modifier.fillMaxWidth().height(1.dp).background(LocalLook.current.rule))

@Composable
private fun Step(title: String, why: String, act: String, other: String? = null, onOther: () -> Unit = {}, go: () -> Unit) {
    Column(Modifier.padding(horizontal = 22.dp).padding(top = 14.dp)) {
        T(title, bold = true)
        T(why, c = LocalLook.current.soft, z = 14.sp)
        Row(horizontalArrangement = Arrangement.spacedBy(24.dp)) { Act(act, go); if (other != null) Act(other, onOther) }
    }
    Divider()
}

@Composable
private fun MoveRow(t: Move) {
    val k = LocalLook.current
    Column(Modifier.padding(22.dp, 12.dp)) {
        T(if (t.files > 1) "${t.name} and ${t.files - 1} more" else t.name.ifEmpty { "Files" }, bold = true, lines = 1)
        val avg = if (t.ms > 0) t.total * 1000 / t.ms else 0
        val speed = if (avg > 1_000_000) " at ${size(avg)}/s" else ""
        T(
            when (t.state) {
                "moving" -> "${(t.part * 100).toInt()}% at ${size(t.rate)}/s"
                "waiting" -> if (Link.online) "In line" else "Waiting for your laptop"
                "done" -> (if (t.sending) "Sent, " else "Saved in Download, ") + size(t.total) + speed
                "stopped" -> "Stopped"
                else -> "Didn't make it: ${t.error ?: "unknown reason"}"
            }, c = if (t.state == "failed") k.warn else k.soft, z = 14.sp,
        )
        if (t.live) Act("Stop") { Link.work.post { runCatching { Core.ask(obj("do" to "stop", "id" to t.id)) } } }
    }
    Divider()
}

@Composable
private fun Toggle(s: String, key: String, start: Boolean = true) {
    val k = LocalLook.current
    var on by remember { mutableStateOf(Link.prefs.getBoolean(key, start)) }
    val set = { v: Boolean -> on = v; Link.prefs.edit().putBoolean(key, v).apply(); if (key == "direct") Link.work.post { Link.offerDirect() }; if (key == "calls") Calls.begin() }
    Row(Modifier.clickable(role = Role.Switch) { set(!on) }.padding(22.dp, 6.dp), verticalAlignment = Alignment.CenterVertically) {
        T(s, Modifier.weight(1f))
        Switch(on, null, Modifier.padding(start = 12.dp, top = 8.dp, bottom = 8.dp), colors = SwitchDefaults.colors(checkedTrackColor = k.court, checkedThumbColor = k.paint))
    }
    Divider()
}
