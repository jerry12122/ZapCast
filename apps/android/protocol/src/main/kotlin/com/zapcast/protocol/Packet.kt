package com.zapcast.protocol

object Packet {
    const val MAGIC = 0x5A43
    const val WIRE_VERSION = 1
    const val HEADER_LEN = 32
    const val AEAD_TAG_LEN = 16
    const val MAX_PAYLOAD = 1200
    const val MAX_PAYLOAD_ENCRYPTED = MAX_PAYLOAD - AEAD_TAG_LEN
    const val FLAG_KEYFRAME = 1
    const val FLAG_ENCRYPTED = 2
}

enum class StreamKind(val id: Int) {
    Video(1),
    Audio(2),
    Cursor(3);

    companion object {
        fun fromId(id: Int): StreamKind = when (id) {
            1 -> Video
            2 -> Audio
            3 -> Cursor
            else -> throw PacketException.Kind(id)
        }
    }
}

sealed class PacketException(message: String) : Exception(message) {
    data object Short : PacketException("packet too short")
    data object BadMagic : PacketException("bad magic or version")
    class Kind(val kind: Int) : PacketException("unknown stream kind $kind")
    data object Frag : PacketException("bad fragment index")
}

data class Header(
    val kind: StreamKind,
    val sessionId: Long,
    val packetSeq: Long,
    val frameId: Long,
    val ptsUs: Long,
    val fragIdx: Int,
    val fragCount: Int,
    val flags: Int,
) {
    fun write(out: ByteArray, offset: Int = 0) {
        fun be16(at: Int, v: Int) {
            out[offset + at] = (v ushr 8).toByte()
            out[offset + at + 1] = v.toByte()
        }
        fun be32(at: Int, v: Long) {
            out[offset + at] = (v ushr 24).toByte()
            out[offset + at + 1] = (v ushr 16).toByte()
            out[offset + at + 2] = (v ushr 8).toByte()
            out[offset + at + 3] = v.toByte()
        }
        fun be64(at: Int, v: Long) {
            for (i in 0 until 8) out[offset + at + i] = (v ushr (56 - 8 * i)).toByte()
        }
        be16(0, Packet.MAGIC)
        out[offset + 2] = Packet.WIRE_VERSION.toByte()
        out[offset + 3] = kind.id.toByte()
        be32(4, sessionId)
        be32(8, packetSeq)
        be32(12, frameId)
        be64(16, ptsUs)
        be16(24, fragIdx)
        be16(26, fragCount)
        out[offset + 28] = flags.toByte()
        out[offset + 29] = 0
        out[offset + 30] = 0
        out[offset + 31] = 0
    }

    fun toBytes(): ByteArray {
        val out = ByteArray(Packet.HEADER_LEN)
        write(out)
        return out
    }

    companion object {
        fun parse(buf: ByteArray, length: Int = buf.size): Pair<Header, ByteArray> {
            if (length < Packet.HEADER_LEN) throw PacketException.Short
            fun be16(i: Int) = ((buf[i].toInt() and 0xff) shl 8) or (buf[i + 1].toInt() and 0xff)
            fun be32(i: Int): Long =
                ((buf[i].toLong() and 0xff) shl 24) or
                    ((buf[i + 1].toLong() and 0xff) shl 16) or
                    ((buf[i + 2].toLong() and 0xff) shl 8) or
                    (buf[i + 3].toLong() and 0xff)
            fun be64(i: Int): Long {
                var v = 0L
                for (k in 0 until 8) v = (v shl 8) or (buf[i + k].toLong() and 0xff)
                return v
            }
            if (be16(0) != Packet.MAGIC || (buf[2].toInt() and 0xff) != Packet.WIRE_VERSION) {
                throw PacketException.BadMagic
            }
            val h = Header(
                kind = StreamKind.fromId(buf[3].toInt() and 0xff),
                sessionId = be32(4),
                packetSeq = be32(8),
                frameId = be32(12),
                ptsUs = be64(16),
                fragIdx = be16(24),
                fragCount = be16(26),
                flags = buf[28].toInt() and 0xff,
            )
            if (h.fragCount == 0 || h.fragIdx >= h.fragCount) throw PacketException.Frag
            val payload = buf.copyOfRange(Packet.HEADER_LEN, length)
            return h to payload
        }
    }
}

class Packetizer(val sessionId: Long, encrypted: Boolean = false) {
    private var nextSeq = 0L
    private var nextFrame = 0L
    var encrypted: Boolean = encrypted
        private set

    fun setEncrypted(value: Boolean) {
        encrypted = value
    }

    fun maxPayload(): Int = if (encrypted) Packet.MAX_PAYLOAD_ENCRYPTED else Packet.MAX_PAYLOAD

    fun packetize(kind: StreamKind, ptsUs: Long, keyframe: Boolean, data: ByteArray): List<ByteArray> {
        val max = maxPayload()
        val chunks = ArrayList<ByteArray>()
        if (data.isEmpty()) {
            chunks += ByteArray(0)
        } else {
            var off = 0
            while (off < data.size) {
                val n = minOf(max, data.size - off)
                chunks += data.copyOfRange(off, off + n)
                off += n
            }
        }
        val fragCount = minOf(chunks.size, 0xffff)
        val frameId = nextFrame
        nextFrame = (nextFrame + 1) and 0xffffffffL
        val flags = (if (keyframe) Packet.FLAG_KEYFRAME else 0) or (if (encrypted) Packet.FLAG_ENCRYPTED else 0)
        val out = ArrayList<ByteArray>(fragCount)
        for (i in 0 until fragCount) {
            val c = chunks[i]
            val pkt = ByteArray(Packet.HEADER_LEN + c.size)
            Header(
                kind = kind,
                sessionId = sessionId,
                packetSeq = nextSeq,
                frameId = frameId,
                ptsUs = ptsUs,
                fragIdx = i,
                fragCount = fragCount,
                flags = flags,
            ).write(pkt)
            System.arraycopy(c, 0, pkt, Packet.HEADER_LEN, c.size)
            nextSeq = (nextSeq + 1) and 0xffffffffL
            out += pkt
        }
        return out
    }
}

data class Frame(
    val frameId: Long,
    val ptsUs: Long,
    val keyframe: Boolean,
    val data: ByteArray,
)

data class LossWindow(var expected: Long = 0, var received: Long = 0) {
    fun lossPct(): Float =
        if (expected == 0L) 0f else (expected - received).coerceAtLeast(0) * 100f / expected
}

private fun seqNewer(a: Long, b: Long): Boolean = ((a - b).toInt()) > 0

class Reassembler {
    private var sessionId: Long? = null
    private val partial = sortedMapOf<Long, Partial>()
    private var lastDelivered: Long? = null
    private var highestSeq: Long? = null
    private val window = LossWindow()
    private var dropped = 0
    private var droppedKeyframe = false

    private class Partial(
        val ptsUs: Long,
        val keyframe: Boolean,
        val frags: Array<ByteArray?>,
        var have: Int = 0,
    )

    fun setSession(id: Long) {
        sessionId = id
        partial.clear()
        lastDelivered = null
        highestSeq = null
        window.expected = 0
        window.received = 0
        dropped = 0
        droppedKeyframe = false
    }

    fun push(h: Header, payload: ByteArray): Frame? {
        sessionId?.let { if (it != h.sessionId) return null }
        when (val hi = highestSeq) {
            null -> {
                highestSeq = h.packetSeq
                window.expected += 1
            }
            else -> if (seqNewer(h.packetSeq, hi)) {
                window.expected += (h.packetSeq - hi) and 0xffffffffL
                highestSeq = h.packetSeq
            }
        }
        window.received += 1

        lastDelivered?.let { last ->
            if (!seqNewer(h.frameId, last)) return null
        }
        val p = partial.getOrPut(h.frameId) {
            Partial(h.ptsUs, h.flags and Packet.FLAG_KEYFRAME != 0, arrayOfNulls(h.fragCount))
        }
        if (p.frags.size != h.fragCount) return null
        if (p.frags[h.fragIdx] == null) {
            p.frags[h.fragIdx] = payload
            p.have += 1
        }
        if (p.have < p.frags.size) {
            while (partial.size > 8) {
                dropFrame(partial.firstKey())
            }
            return null
        }
        val done = partial.remove(h.frameId)!!
        val older = partial.keys.filter { seqNewer(h.frameId, it) }
        for (id in older) dropFrame(id)
        lastDelivered?.let { last ->
            dropped += ((h.frameId - last - 1) and 0xffffffffL).toInt().coerceAtLeast(0)
        }
        lastDelivered = h.frameId
        val size = done.frags.sumOf { it?.size ?: 0 }
        val data = ByteArray(size)
        var off = 0
        for (f in done.frags) {
            val frag = f!!
            System.arraycopy(frag, 0, data, off, frag.size)
            off += frag.size
        }
        return Frame(h.frameId, done.ptsUs, done.keyframe, data)
    }

    private fun dropFrame(id: Long) {
        val p = partial.remove(id) ?: return
        if (p.keyframe) droppedKeyframe = true
    }

    fun takeLoss(): LossWindow {
        val copy = LossWindow(window.expected, window.received)
        window.expected = 0
        window.received = 0
        return copy
    }

    fun takeDropped(): Pair<Int, Boolean> {
        val r = dropped to droppedKeyframe
        dropped = 0
        droppedKeyframe = false
        return r
    }
}
