package com.zapcast.protocol

data class ClockSample(val offsetUs: Long, val rttUs: Long)

fun clockSample(t1: Long, t2: Long, t3: Long, t4: Long): ClockSample {
    val offset = ((t2 - t1) + (t3 - t4)) / 2
    val rtt = (t4 - t1) - (t3 - t2)
    return ClockSample(offset, rtt)
}

class ClockSync {
    private val window = ArrayList<ClockSample>()
    private val cap = 8
    private var appliedUs: Double? = null
    var maxSlewUsPerS: Double = 500.0

    fun add(s: ClockSample) {
        if (s.rttUs < 0) return
        window += s
        if (window.size > cap) window.removeAt(0)
    }

    fun best(): ClockSample? = window.minByOrNull { it.rttUs }

    fun rttUs(): Long? = window.lastOrNull()?.rttUs

    fun tick(dtS: Double): Long? {
        val target = best()?.offsetUs?.toDouble() ?: return null
        val cur = appliedUs
        val next = if (cur == null) target else {
            val step = maxSlewUsPerS * dtS
            cur + (target - cur).coerceIn(-step, step)
        }
        appliedUs = next
        return kotlin.math.round(next).toLong()
    }
}

class KeyframeGate {
    private var brokenSince: Long? = null
    private var lastRequest: Long? = null
    private var immediate = false

    fun onDamage(nowMs: Long) {
        if (brokenSince == null) brokenSince = nowMs
    }

    fun onKeyframe() {
        brokenSince = null
        immediate = false
    }

    fun requestNow(nowMs: Long) {
        onDamage(nowMs)
        immediate = true
    }

    fun poll(nowMs: Long, keyframeLost: Boolean): Boolean {
        if (keyframeLost) onDamage(nowMs)
        val since = brokenSince ?: return false
        lastRequest?.let { if (nowMs - it < 1_000) return false }
        if (immediate || keyframeLost || nowMs - since >= 500) {
            immediate = false
            lastRequest = nowMs
            return true
        }
        return false
    }
}

fun nowUs(): Long = System.nanoTime() / 1_000

fun startKbps(width: Int, height: Int, fps: Int): Int {
    val px = width.toLong() * height.toLong()
    val base = when {
        px >= 3840L * 2160 * 9 / 10 -> 45_000
        px >= 2560L * 1440 * 9 / 10 -> 25_000
        px >= 1920L * 1080 * 9 / 10 -> 15_000
        else -> 8_000
    }
    val scaled = base.toLong() * fps.coerceIn(24, 120) / 60
    return scaled.toInt().coerceIn(8_000, 45_000)
}
