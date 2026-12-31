package app.carry.sync

import android.app.Notification
import android.app.NotificationManager
import android.app.RemoteInput
import android.content.ComponentName
import android.content.Context
import android.content.Intent
import android.graphics.Bitmap
import android.graphics.Canvas
import android.os.Bundle
import android.provider.Settings
import android.service.notification.NotificationListenerService
import android.service.notification.StatusBarNotification
import java.io.ByteArrayOutputStream

/** Passes notifications on to the laptop, and replies back. */
class Notes : NotificationListenerService() {
    companion object {
        @Volatile var instance: Notes? = null
        fun allowed(c: Context) = Settings.Secure.getString(c.contentResolver, "enabled_notification_listeners")
            ?.split(":")?.any { ComponentName.unflattenFromString(it)?.packageName == c.packageName } == true
    }

    private val sent = LinkedHashMap<String, Int>()
    private val icons = HashMap<String, ByteArray?>()

    override fun onListenerConnected() {
        instance = this; LinkService.start(this)
        // A call may already be going on.
        Link.work.post { runCatching { activeNotifications.forEach { Calls.saw(it) } } }
    }
    override fun onListenerDisconnected() { instance = null }

    override fun onNotificationPosted(n: StatusBarNotification) {
        val rank = Ranking().also { currentRanking?.getRanking(n.key, it) }
        Link.work.post { runCatching { pass(n, rank) } }
    }

    @Suppress("DEPRECATION")
    private fun pass(s: StatusBarNotification, rank: Ranking) {
        val n = s.notification
        if (s.packageName == packageName || s.packageName == "android" || s.packageName == "com.android.systemui") return
        if (Calls.saw(s)) return
        if (n.flags and (Notification.FLAG_ONGOING_EVENT or Notification.FLAG_FOREGROUND_SERVICE or Notification.FLAG_GROUP_SUMMARY) != 0) return
        if (n.category == Notification.CATEGORY_TRANSPORT || n.category == Notification.CATEGORY_PROGRESS) return
        val x = n.extras
        if (x.getInt(Notification.EXTRA_PROGRESS_MAX, 0) > 0) return
        var title = x.getCharSequence(Notification.EXTRA_TITLE)?.toString() ?: ""
        var text = (x.getCharSequence(Notification.EXTRA_BIG_TEXT) ?: x.getCharSequence(Notification.EXTRA_TEXT))?.toString() ?: ""
        // Chats: just the newest message, with who said it when it's a group.
        x.getParcelableArray(Notification.EXTRA_MESSAGES)?.lastOrNull()?.let { it as? Bundle }?.let { m ->
            // No sender means it's our own message, like a reply just sent.
            if (m.getCharSequence("sender") == null && m.get("sender_person") == null) return
            m.getCharSequence("text")?.let { t ->
                val who = m.getCharSequence("sender")
                text = if (x.getBoolean(Notification.EXTRA_IS_GROUP_CONVERSATION) && who != null) "$who: $t" else t.toString()
            }
            x.getCharSequence(Notification.EXTRA_CONVERSATION_TITLE)?.let { title = it.toString() }
        }
        if (title.isBlank() && text.isBlank()) return
        val h = (title to text).hashCode()
        val again = sent[s.key] != null
        if (sent.put(s.key, h) == h) return
        if (sent.size > 300) sent.remove(sent.keys.first())
        val silent = rank.importance < NotificationManager.IMPORTANCE_DEFAULT || (again && n.flags and Notification.FLAG_ONLY_ALERT_ONCE != 0)
        Link.tell(
            obj(
                "k" to "notif", "key" to s.key, "app" to label(s.packageName), "pkg" to s.packageName, "title" to title.take(300), "text" to text.take(3000),
                "when" to s.postTime, "silent" to silent, "reply" to answerable(n).takeIf { it >= 0 },
            ),
            icons.getOrPut(s.packageName) { icon(s.packageName) },
        )
    }

    override fun onNotificationRemoved(n: StatusBarNotification) {
        Link.work.post { Calls.left(n.key); if (sent.remove(n.key) != null) Link.tell(obj("k" to "notif_gone", "key" to n.key)) }
    }

    private fun answerable(n: Notification) = n.actions?.indexOfFirst { a -> a.remoteInputs?.any { it.allowFreeFormInput } == true } ?: -1

    fun dismiss(key: String) = cancelNotification(key)

    fun reply(key: String, i: Int, text: String) {
        val a = activeNotifications.firstOrNull { it.key == key }?.notification?.actions?.getOrNull(i)
        val inputs = a?.remoteInputs
        if (a == null || inputs == null) return tellFailed(key)
        val back = Intent()
        RemoteInput.addResultsToIntent(inputs, back, Bundle().apply { inputs.filter { it.allowFreeFormInput }.forEach { putCharSequence(it.resultKey, text) } })
        RemoteInput.setResultsSource(back, RemoteInput.SOURCE_FREE_FORM_INPUT)
        runCatching { a.actionIntent.send(this, 0, back) }.onFailure { tellFailed(key) }
    }

    private fun tellFailed(key: String) { Link.tell(obj("k" to "reply_failed", "key" to key)) }

    private fun label(pkg: String) = runCatching { packageManager.getApplicationLabel(packageManager.getApplicationInfo(pkg, 0)).toString() }.getOrDefault(pkg)

    private fun icon(pkg: String): ByteArray? = runCatching {
        val b = Bitmap.createBitmap(72, 72, Bitmap.Config.ARGB_8888)
        packageManager.getApplicationIcon(pkg).apply { setBounds(0, 0, 72, 72) }.draw(Canvas(b))
        ByteArrayOutputStream().also { b.compress(Bitmap.CompressFormat.PNG, 100, it) }.toByteArray()
    }.getOrNull()
}
