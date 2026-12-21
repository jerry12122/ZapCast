package com.zapcast.android.media

/** Annex-B / length-prefixed NAL helpers so MediaCodec can talk to desktop FFmpeg bitstreams. */
object Nal {
    fun isAnnexB(data: ByteArray): Boolean {
        if (data.size < 4) return false
        return (data[0] == 0.toByte() && data[1] == 0.toByte() && data[2] == 1.toByte()) ||
            (data[0] == 0.toByte() && data[1] == 0.toByte() && data[2] == 0.toByte() && data[3] == 1.toByte())
    }

    fun split(data: ByteArray): List<ByteArray> {
        if (data.isEmpty()) return emptyList()
        if (!isAnnexB(data)) {
            // length-prefixed AVCC/HVCC
            val out = ArrayList<ByteArray>()
            var i = 0
            while (i + 4 <= data.size) {
                val n = ((data[i].toInt() and 0xff) shl 24) or
                    ((data[i + 1].toInt() and 0xff) shl 16) or
                    ((data[i + 2].toInt() and 0xff) shl 8) or
                    (data[i + 3].toInt() and 0xff)
                i += 4
                if (n <= 0 || i + n > data.size) break
                out += data.copyOfRange(i, i + n)
                i += n
            }
            return if (out.isEmpty()) listOf(data) else out
        }
        val starts = ArrayList<Int>()
        var i = 0
        while (i + 3 < data.size) {
            if (data[i] == 0.toByte() && data[i + 1] == 0.toByte() && data[i + 2] == 1.toByte()) {
                starts += i + 3
                i += 3
            } else if (i + 4 <= data.size && data[i] == 0.toByte() && data[i + 1] == 0.toByte() &&
                data[i + 2] == 0.toByte() && data[i + 3] == 1.toByte()
            ) {
                starts += i + 4
                i += 4
            } else i++
        }
        if (starts.isEmpty()) return listOf(data)
        val out = ArrayList<ByteArray>()
        for (idx in starts.indices) {
            val from = starts[idx]
            val to = if (idx + 1 < starts.size) {
                var end = starts[idx + 1]
                // rewind start code
                if (end >= 4 && data[end - 4] == 0.toByte()) end -= 4
                else end -= 3
                end
            } else data.size
            if (to > from) out += data.copyOfRange(from, to)
        }
        return out
    }

    fun toAnnexB(data: ByteArray): ByteArray {
        if (isAnnexB(data)) return data
        val nals = split(data)
        val size = nals.sumOf { 4 + it.size }
        val out = ByteArray(size)
        var o = 0
        for (n in nals) {
            out[o++] = 0; out[o++] = 0; out[o++] = 0; out[o++] = 1
            System.arraycopy(n, 0, out, o, n.size)
            o += n.size
        }
        return out
    }

    fun h264Type(nal: ByteArray): Int = if (nal.isEmpty()) -1 else nal[0].toInt() and 0x1f
    fun hevcType(nal: ByteArray): Int = if (nal.isEmpty()) -1 else (nal[0].toInt() shr 1) and 0x3f

    fun extractCsd(data: ByteArray, hevc: Boolean): Pair<ByteArray?, ByteArray?> {
        val nals = split(toAnnexB(data))
        var csd0: ByteArray? = null
        var csd1: ByteArray? = null
        val start = byteArrayOf(0, 0, 0, 1)
        if (hevc) {
            val vps = nals.firstOrNull { hevcType(it) == 32 }
            val sps = nals.firstOrNull { hevcType(it) == 33 }
            val pps = nals.firstOrNull { hevcType(it) == 34 }
            if (vps != null && sps != null && pps != null) {
                csd0 = start + vps + start + sps + start + pps
            }
        } else {
            val sps = nals.firstOrNull { h264Type(it) == 7 }
            val pps = nals.firstOrNull { h264Type(it) == 8 }
            if (sps != null) csd0 = start + sps
            if (pps != null) csd1 = start + pps
        }
        return csd0 to csd1
    }
}
