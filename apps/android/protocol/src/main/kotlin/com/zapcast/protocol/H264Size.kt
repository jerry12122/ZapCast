package com.zapcast.protocol

/**
 * Width and height a sequence parameter set (without its start code) describes, or null when it
 * makes no sense. A browser does not announce the size, and changes it as the network allows.
 */
fun h264Size(sps: ByteArray): Pair<Int, Int>? {
    if (sps.size < 5 || sps[0].toInt() and 0x1f != 7) return null
    // A 3 after two zeros only keeps the data from looking like a start code.
    val d = ArrayList<Int>(sps.size)
    var zeros = 0
    for (b in sps) {
        val v = b.toInt() and 0xff
        if (zeros >= 2 && v == 3) {
            zeros = 0
            continue
        }
        zeros = if (v == 0) zeros + 1 else 0
        d += v
    }
    var pos = 32 // type, profile, constraints, level
    fun bit(): Int = (d[pos shr 3] shr (7 - (pos and 7)) and 1).also { pos++ }
    fun ue(): Int {
        var n = 0
        while (bit() == 0) require(++n < 31)
        var v = 1
        repeat(n) { v = v shl 1 or bit() }
        return v - 1
    }
    fun se(): Int = ue().let { if (it and 1 == 1) (it + 1) / 2 else -it / 2 }
    fun skipScalingList(size: Int) {
        var last = 8
        var next = 8
        repeat(size) {
            if (next != 0) next = (last + se()) and 0xff
            if (next != 0) last = next
        }
    }
    return try {
        ue() // id
        var chroma = 1
        var separate = 0
        if (d[1] in HIGH_PROFILES) {
            chroma = ue()
            if (chroma == 3) separate = bit()
            ue(); ue(); bit() // bit depths, lossless bypass
            if (bit() == 1) repeat(if (chroma == 3) 12 else 8) { if (bit() == 1) skipScalingList(if (it < 6) 16 else 64) }
        }
        ue() // frame number length
        when (ue()) {
            0 -> ue()
            1 -> {
                bit(); se(); se()
                repeat(ue()) { se() }
            }
        }
        ue(); bit() // reference frames, gaps
        val mbW = ue() + 1
        val mapH = ue() + 1
        val frameOnly = bit()
        if (frameOnly == 0) bit()
        bit()
        var w = mbW * 16
        var h = mapH * 16 * (2 - frameOnly)
        if (bit() == 1) {
            val planar = separate == 0
            val unitX = if (planar && chroma in 1..2) 2 else 1
            val unitY = (if (planar && chroma == 1) 2 else 1) * (2 - frameOnly)
            w -= (ue() + ue()) * unitX
            h -= (ue() + ue()) * unitY
        }
        if (w in 16..8192 && h in 16..8192) w to h else null
    } catch (_: IndexOutOfBoundsException) {
        null
    } catch (_: IllegalArgumentException) {
        null
    }
}

private val HIGH_PROFILES = setOf(100, 110, 122, 244, 44, 83, 86, 118, 128, 138, 139, 134, 135)
