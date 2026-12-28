package app.carry.sync

/** This phone's half of the laptop's "Check the connection". Sends made-up data, measures, and logs. */
object Check {
    @Volatile private var until = 0L

    fun start(up: Boolean) {
        Trail.add("check: ${if (up) "phone to laptop" else "laptop to phone"}, phone on ${Net.full()}, ${Net.abilities()}")
        until = if (up) System.currentTimeMillis() + 8000 else 0
        val r = Net.router()
        if (r != null) Link.tell(obj("k" to "router", "ip" to r))
        // One on its way and one waiting: the link never runs dry, and nothing piles up.
        if (up) { more(); more() }
        if (r != null) Thread {
            Thread.sleep(500)
            val s = "phone to the router, link busy: ${ping(r)}"
            Trail.add(s)
            Link.work.post { Link.tell(obj("k" to "said", "text" to s)) }
        }.start()
    }

    fun got() { Link.tell(obj("k" to "probe_ok")) }

    fun more() { if (System.currentTimeMillis() < until) Link.tell(obj("k" to "probe"), junk) }

    private val junk by lazy { ByteArray(128 shl 10) { 7 } }

    private fun ping(ip: String) = runCatching {
        val p = ProcessBuilder("/system/bin/ping", "-c", "10", "-i", "0.2", "-w", "5", ip).redirectErrorStream(true).start()
        val out = p.inputStream.bufferedReader().readText()
        val lost = Regex("(\\d+)% packet loss").find(out)?.groupValues?.get(1)
        val ms = Regex("= [\\d.]+/([\\d.]+)/([\\d.]+)").find(out)
        "${lost ?: "?"}% of 10 pings lost, ${ms?.groupValues?.get(1) ?: "?"} ms on average, ${ms?.groupValues?.get(2) ?: "?"} at worst"
    }.getOrElse { "can't ask (${it.javaClass.simpleName})" }
}
