package app.carry.sync

import org.json.JSONObject

/** The shared Rust core. Everything goes through one JSON doorway. */
object Core {
    init { System.loadLibrary("yeet") }

    private external fun run(cmd: String, blob: ByteArray?, target: Any): String

    @Suppress("unused") // Called from Rust, on its own threads.
    fun onEvent(json: String, blob: ByteArray?) {
        val e = JSONObject(json)
        // The mouse doesn't wait in line behind clipboards and files.
        when (e.optString("e")) {
            "live" -> Screen.live(e.getJSONObject("body"))
            "live_on", "live_off" -> Screen.linked(e.getString("id"), e.getString("e") == "live_on")
            else -> Link.onEvent(e, blob)
        }
    }

    /** Returns the "ok" value, or throws with a message fit for people. */
    fun ask(cmd: JSONObject, blob: ByteArray? = null): Any? {
        val r = JSONObject(run(cmd.toString(), blob, this))
        if (r.has("err")) throw IllegalStateException(r.getString("err"))
        return r.opt("ok")
    }
}

fun obj(vararg p: Pair<String, Any?>) = JSONObject().apply { p.forEach { put(it.first, it.second) } }
