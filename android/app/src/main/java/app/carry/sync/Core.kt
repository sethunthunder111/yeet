package app.carry.sync

import org.json.JSONObject

/** The shared Rust core. Everything goes through one JSON doorway. */
object Core {
    init { System.loadLibrary("yeet") }

    private external fun run(cmd: String, blob: ByteArray?, target: Any): String

    @Suppress("unused") // Called from Rust, on its own threads.
    fun onEvent(json: String, blob: ByteArray?) = Link.onEvent(JSONObject(json), blob)

    /** Returns the "ok" value, or throws with a message fit for people. */
    fun ask(cmd: JSONObject, blob: ByteArray? = null): Any? {
        val r = JSONObject(run(cmd.toString(), blob, this))
        if (r.has("err")) throw IllegalStateException(r.getString("err"))
        return r.opt("ok")
    }
}

fun obj(vararg p: Pair<String, Any?>) = JSONObject().apply { p.forEach { put(it.first, it.second) } }
