package app.carry.sync

import android.Manifest
import android.annotation.SuppressLint
import android.app.ActivityOptions
import android.app.Notification
import android.app.PendingIntent
import android.content.pm.ApplicationInfo
import android.content.pm.PackageManager
import android.os.Build
import android.provider.Settings
import android.service.notification.StatusBarNotification
import android.telecom.TelecomManager
import android.telephony.PhoneStateListener
import android.telephony.TelephonyCallback
import android.telephony.TelephonyManager

/**
 * Tells the laptop about calls, and does what's pressed there.
 * Phone calls go through Android's own call service. Calls in other apps go through the buttons on their notification.
 * Who is calling comes from that notification too, so the call log is never read.
 */
object Calls {
    val asks = arrayOf(Manifest.permission.READ_PHONE_STATE, Manifest.permission.ANSWER_PHONE_CALLS)
    val allowed get() = asks.all { Link.app.checkSelfPermission(it) == PackageManager.PERMISSION_GRANTED }
    val hasPhone get() = Link.app.packageManager.hasSystemFeature(PackageManager.FEATURE_TELEPHONY)

    private class Call(val id: String, var state: String, var who: String, val app: String, val pkg: String, var answer: PendingIntent?, var end: PendingIntent?, val since: Long = System.currentTimeMillis())

    private const val PHONE = "phone"
    private val calls = LinkedHashMap<String, Call>()
    private val tm get() = Link.app.getSystemService(TelephonyManager::class.java)
    private val telecom get() = Link.app.getSystemService(TelecomManager::class.java)
    private var listening: Any? = null
    /** From the dialer's notification, which can come before or after the ringing itself. */
    private var name = ""

    private val on get() = Link.prefs.getBoolean("calls", true)

    /** Safe to call often: after a permission, on every connection. All of this runs on the work thread. */
    fun begin() = Link.work.post {
        if (hasPhone && allowed && listening == null) runCatching {
            if (Build.VERSION.SDK_INT >= 31) {
                val c = object : TelephonyCallback(), TelephonyCallback.CallStateListener { override fun onCallStateChanged(s: Int) = phone(s) }
                tm.registerTelephonyCallback({ Link.work.post(it) }, c)
                listening = c
            } else @Suppress("DEPRECATION") {
                val c = object : PhoneStateListener({ Link.work.post(it) }) { @Deprecated("") override fun onCallStateChanged(s: Int, n: String?) = phone(s) }
                tm.listen(c, PhoneStateListener.LISTEN_CALL_STATE)
                listening = c
            }
        }.onFailure { Trail.add("calls: can't listen: ${it.javaClass.simpleName}") }
        val bt = runCatching { Settings.Secure.getString(Link.app.contentResolver, "bluetooth_name") }.getOrNull() ?: runCatching { Settings.Global.getString(Link.app.contentResolver, Settings.Global.DEVICE_NAME) }.getOrNull()
        Link.tell(obj("k" to "can_call", "on" to (hasPhone && allowed && on), "bt" to bt))
        calls.values.forEach(::send)
    }

    private fun phone(s: Int) {
        val c = calls[PHONE]
        when (s) {
            TelephonyManager.CALL_STATE_IDLE -> { name = ""; if (c != null) gone(PHONE) }
            TelephonyManager.CALL_STATE_RINGING -> if (c == null) {
                val n = Call(PHONE, "ringing", name, "Phone", "", null, null)
                calls[PHONE] = n
                // The name is usually a moment behind the ringing.
                Link.work.postDelayed({ if (calls[PHONE] === n) send(n) }, if (name.isEmpty()) 700 else 0)
            }
            TelephonyManager.CALL_STATE_OFFHOOK -> {
                val n = Call(PHONE, "talking", c?.who?.ifEmpty { null } ?: name, "Phone", "", null, null)
                calls[PHONE] = n
                send(n)
            }
        }
        Trail.add("calls: phone ${when (s) { 1 -> "ringing"; 2 -> "in a call"; else -> "quiet" }}")
    }

    private fun send(c: Call) {
        if (!on) return
        val phone = c.id == PHONE
        Link.tell(obj("k" to "call", "id" to c.id, "state" to c.state, "who" to c.who.take(80), "app" to c.app, "since" to c.since,
            "answer" to (phone || c.answer != null), "end" to (phone || c.end != null)))
    }

    private fun gone(id: String) {
        if (calls.remove(id) != null) Link.tell(obj("k" to "call", "id" to id, "state" to "none"))
    }

    /** A call's notification. True: it's dealt with here and isn't an ordinary one. */
    @Suppress("DEPRECATION")
    fun saw(s: StatusBarNotification): Boolean {
        val n = s.notification
        val x = n.extras
        val type = x.getInt("android.callType", 0)
        if (n.category != Notification.CATEGORY_CALL && type == 0) return false
        val who = x.getCharSequence(Notification.EXTRA_TITLE)?.toString()?.trim() ?: ""
        if (allowed && hasPhone && system(s.packageName)) {
            if (who.isNotEmpty() && who != name) {
                name = who
                calls[PHONE]?.let { if (it.who != who) { it.who = who; send(it) } }
            }
            return true
        }
        // The style Android gives calls says which button is which. Without it, guessing could hang up on someone.
        val state = when (type) { 1, 3 -> "ringing"; 2 -> "talking"; else -> if (n.fullScreenIntent != null) "ringing" else return n.flags and Notification.FLAG_ONGOING_EVENT != 0 }
        val answer = x.getParcelable<PendingIntent>("android.answerIntent")
        val end = x.getParcelable<PendingIntent>("android.declineIntent") ?: x.getParcelable("android.hangUpIntent")
        val was = calls[s.key]
        if (was != null && was.state == state && was.who == who) { was.answer = answer; was.end = end; return true }
        val label = runCatching { Link.app.packageManager.run { getApplicationLabel(getApplicationInfo(s.packageName, 0)).toString() } }.getOrDefault("")
        val c = Call(s.key, state, who, label, s.packageName, answer, end)
        calls[s.key] = c
        send(c)
        return true
    }

    fun left(key: String) { gone(key) }

    private fun system(pkg: String) = runCatching { Link.app.packageManager.getApplicationInfo(pkg, 0).flags and ApplicationInfo.FLAG_SYSTEM != 0 }.getOrDefault(false)

    @SuppressLint("MissingPermission")
    @Suppress("DEPRECATION")
    fun press(id: String, act: String) {
        if (!on) return
        val c = calls[id] ?: return no("That call is already over")
        val r = runCatching {
            if (id == PHONE) {
                if (act == "answer") telecom.acceptRingingCall() else check(telecom.endCall()) { "refused" }
            } else {
                val i = (if (act == "answer") c.answer else c.end) ?: error("no button")
                val o = ActivityOptions.makeBasic()
                if (Build.VERSION.SDK_INT >= 34) o.setPendingIntentBackgroundActivityStartMode(ActivityOptions.MODE_BACKGROUND_ACTIVITY_START_ALLOWED)
                i.send(Link.app, 0, null, null, null, null, o.toBundle())
            }
        }
        Trail.add("calls: $act from the laptop: ${r.exceptionOrNull()?.javaClass?.simpleName ?: "passed on"}")
        if (r.isFailure) return no("Your phone didn't let Yeet do that. Use the phone for this call")
        // Passed on isn't done. Some apps only answer on their own screen.
        if (act == "answer") Link.work.postDelayed({ if (calls[id]?.state == "ringing") no("The phone is still ringing. Answer it there this time") }, 5000)
    }

    private fun no(why: String) { Link.tell(obj("k" to "call_no", "why" to why)) }
}
