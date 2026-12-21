package com.zapcast.android.media

import android.media.MediaCodec
import android.media.MediaFormat
import android.view.Surface
import com.zapcast.protocol.VideoCodec
import java.util.concurrent.atomic.AtomicBoolean

class VideoDecoder(
    private val surface: Surface,
    private val codec: VideoCodec,
    private val width: Int,
    private val height: Int,
) {
    private var decoder: MediaCodec? = null
    private val running = AtomicBoolean(false)
    var framesOut: Long = 0
        private set

    fun start(csd0: ByteArray? = null, csd1: ByteArray? = null) {
        val mime = if (codec == VideoCodec.Hevc) MediaFormat.MIMETYPE_VIDEO_HEVC else MediaFormat.MIMETYPE_VIDEO_AVC
        val format = MediaFormat.createVideoFormat(mime, width.coerceAtLeast(16), height.coerceAtLeast(16))
        if (csd0 != null) format.setByteBuffer("csd-0", java.nio.ByteBuffer.wrap(csd0))
        if (csd1 != null) format.setByteBuffer("csd-1", java.nio.ByteBuffer.wrap(csd1))
        try {
            format.setInteger("low-latency", 1)
        } catch (_: Exception) {
        }
        val dec = MediaCodec.createDecoderByType(mime)
        dec.configure(format, surface, null, 0)
        dec.start()
        decoder = dec
        running.set(true)
        Thread({ drain() }, "zapcast-decoder").start()
    }

    fun queue(data: ByteArray, ptsUs: Long, keyframe: Boolean) {
        val dec = decoder ?: return
        val annex = Nal.toAnnexB(data)
        val ix = try {
            dec.dequeueInputBuffer(10_000)
        } catch (_: Exception) {
            return
        }
        if (ix < 0) return
        val buf = dec.getInputBuffer(ix) ?: return
        buf.clear()
        buf.put(annex)
        val flags = if (keyframe) MediaCodec.BUFFER_FLAG_KEY_FRAME else 0
        dec.queueInputBuffer(ix, 0, annex.size, ptsUs, flags)
    }

    fun stop() {
        running.set(false)
        try { decoder?.stop() } catch (_: Exception) {}
        try { decoder?.release() } catch (_: Exception) {}
        decoder = null
    }

    private fun drain() {
        val info = MediaCodec.BufferInfo()
        while (running.get()) {
            val dec = decoder ?: break
            val ix = try {
                dec.dequeueOutputBuffer(info, 10_000)
            } catch (_: Exception) {
                break
            }
            if (ix >= 0) {
                dec.releaseOutputBuffer(ix, true)
                framesOut++
            }
        }
    }
}
