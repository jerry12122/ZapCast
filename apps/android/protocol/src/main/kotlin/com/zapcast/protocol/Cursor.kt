package com.zapcast.protocol

data class CursorShape(
    val shapeId: Long,
    val width: Int,
    val height: Int,
    val hotspotX: Int,
    val hotspotY: Int,
    val pixels: ByteArray,
) {
    fun isReference(): Boolean = pixels.isEmpty() && width > 0 && height > 0

    companion object {
        fun computeId(width: Int, height: Int, hotspotX: Int, hotspotY: Int, pixels: ByteArray): Long {
            var hash = 0xcbf29ce484222325uL
            val prime = 0x100000001b3uL
            fun feed(bytes: ByteArray) {
                for (b in bytes) {
                    hash = hash xor (b.toUByte().toULong())
                    hash *= prime
                }
            }
            fun le32(v: Int) = byteArrayOf(v.toByte(), (v ushr 8).toByte(), (v ushr 16).toByte(), (v ushr 24).toByte())
            feed(le32(width)); feed(le32(height)); feed(le32(hotspotX)); feed(le32(hotspotY)); feed(pixels)
            return hash.toLong()
        }
    }
}

data class CursorUpdate(
    val ptsUs: Long,
    val x: Int,
    val y: Int,
    val visible: Boolean,
    val shape: CursorShape?,
) {
    fun toBytes(): ByteArray {
        val extra = if (shape != null) 28 + shape.pixels.size else 0
        val out = ByteArray(18 + extra)
        fun le64(at: Int, v: Long) { for (i in 0 until 8) out[at + i] = (v ushr (8 * i)).toByte() }
        fun le32(at: Int, v: Int) {
            out[at] = v.toByte(); out[at + 1] = (v ushr 8).toByte(); out[at + 2] = (v ushr 16).toByte(); out[at + 3] = (v ushr 24).toByte()
        }
        le64(0, ptsUs)
        le32(8, x)
        le32(12, y)
        out[16] = if (visible) 1 else 0
        if (shape != null) {
            out[17] = 1
            le64(18, shape.shapeId)
            le32(26, shape.width)
            le32(30, shape.height)
            le32(34, shape.hotspotX)
            le32(38, shape.hotspotY)
            le32(42, shape.pixels.size)
            System.arraycopy(shape.pixels, 0, out, 46, shape.pixels.size)
        } else {
            out[17] = 0
        }
        return out
    }

    companion object {
        fun fromBytes(data: ByteArray): CursorUpdate? {
            if (data.size < 18) return null
            fun le64(at: Int): Long {
                var v = 0L
                for (i in 0 until 8) v = v or ((data[at + i].toLong() and 0xff) shl (8 * i))
                return v
            }
            fun le32(at: Int): Int =
                (data[at].toInt() and 0xff) or
                    ((data[at + 1].toInt() and 0xff) shl 8) or
                    ((data[at + 2].toInt() and 0xff) shl 16) or
                    ((data[at + 3].toInt() and 0xff) shl 24)
            val pts = le64(0)
            val x = le32(8)
            val y = le32(12)
            val visible = data[16] != 0.toByte()
            val hasShape = data[17] != 0.toByte()
            val shape = if (hasShape) {
                if (data.size < 46) return null
                val pixelsLen = le32(42)
                if (pixelsLen < 0 || data.size < 46 + pixelsLen) return null
                CursorShape(le64(18), le32(26), le32(30), le32(34), le32(38), data.copyOfRange(46, 46 + pixelsLen))
            } else null
            return CursorUpdate(pts, x, y, visible, shape)
        }
    }
}
