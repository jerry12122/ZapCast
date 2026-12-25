package com.zapcast.android.media

import android.media.MediaCodec
import android.media.MediaCodecInfo.CodecCapabilities
import android.media.MediaCodecList
import android.media.MediaFormat
import android.os.Build
import android.util.Log
import android.view.Surface
import com.zapcast.protocol.VideoCodec
import java.nio.ByteBuffer
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.atomic.AtomicBoolean

class VideoDecoder(
    private val surface: Surface,
    val codec: VideoCodec,
    private val width: Int,
    private val height: Int,
) {
    private var decoder: MediaCodec? = null
    private var drainer: Thread? = null
    private val running = AtomicBoolean(false)
    private val sentAt = ConcurrentHashMap<Long, Long>()
    @Volatile var failed = false
        private set
    /** From handing a picture in to getting it back, smoothed. */
    @Volatile var decodeMs = 0f
        private set
    var name = ""
        private set

    fun start(csd0: ByteArray, csd1: ByteArray?) {
        val dec = try {
            open(csd0, csd1, lowLatency = true)
        } catch (e: Exception) {
            // Some TVs refuse a decoder outright over a key they do not know.
            Log.w(TAG, "low-latency decoder refused, trying a plain one", e)
            open(csd0, csd1, lowLatency = false)
        }
        decoder = dec
        name = dec.name
        Log.i(TAG, "decoder $name for ${width}x$height ${codec.wire}")
        running.set(true)
        drainer = Thread({ drain(dec) }, "zapcast-decoder").apply { start() }
    }

    private fun open(csd0: ByteArray, csd1: ByteArray?, lowLatency: Boolean): MediaCodec {
        val mime = mimeOf(codec)
        val format = MediaFormat.createVideoFormat(mime, width.coerceAtLeast(16), height.coerceAtLeast(16))
        format.setByteBuffer("csd-0", ByteBuffer.wrap(csd0))
        if (csd1 != null) format.setByteBuffer("csd-1", ByteBuffer.wrap(csd1))
        // The default is sized for film; a detailed desktop keyframe can be larger.
        format.setInteger(MediaFormat.KEY_MAX_INPUT_SIZE, (width * height).coerceAtLeast(2 shl 20))
        val dec = MediaCodec.createDecoderByType(mime)
        try {
            if (lowLatency) {
                for (key in VENDOR_LOW_LATENCY_KEYS) format.setInteger(key, 1)
                // Unlike the vendor keys, this one makes a decoder without the feature refuse the lot.
                if (Build.VERSION.SDK_INT >= 30 &&
                    dec.codecInfo.getCapabilitiesForType(mime).isFeatureSupported(CodecCapabilities.FEATURE_LowLatency)
                ) format.setInteger(MediaFormat.KEY_LOW_LATENCY, 1)
            }
            dec.configure(format, surface, null, 0)
            dec.start()
        } catch (e: Exception) {
            dec.release()
            throw e
        }
        return dec
    }

    /** Returns false when the picture did not go in, so the ones after it cannot be decoded either. */
    fun queue(data: ByteArray, ptsUs: Long, keyframe: Boolean): Boolean {
        val dec = decoder ?: return false
        return try {
            val annex = Nal.toAnnexB(data)
            val ix = dec.dequeueInputBuffer(40_000)
            if (ix < 0) return false
            val buf = dec.getInputBuffer(ix)!!
            buf.clear()
            val fits = annex.size <= buf.remaining()
            if (fits) buf.put(annex)
            sentAt[ptsUs] = System.nanoTime()
            dec.queueInputBuffer(ix, 0, if (fits) annex.size else 0, ptsUs, if (keyframe) MediaCodec.BUFFER_FLAG_KEY_FRAME else 0)
            fits
        } catch (e: IllegalStateException) {
            Log.w(TAG, "decoder stopped working", e)
            failed = true
            false
        }
    }

    fun stop() {
        running.set(false)
        drainer?.join(500)
        try { decoder?.stop() } catch (_: Exception) {}
        try { decoder?.release() } catch (_: Exception) {}
        decoder = null
    }

    private fun drain(dec: MediaCodec) {
        val info = MediaCodec.BufferInfo()
        try {
            while (running.get()) {
                var ix = dec.dequeueOutputBuffer(info, 10_000)
                if (ix < 0) continue
                var pts = info.presentationTimeUs
                // After a hiccup several come out at once: show the newest, or the delay would stay.
                while (true) {
                    val next = dec.dequeueOutputBuffer(info, 0)
                    if (next < 0) break
                    dec.releaseOutputBuffer(ix, false)
                    ix = next
                    pts = info.presentationTimeUs
                }
                dec.releaseOutputBuffer(ix, true)
                sentAt[pts]?.let {
                    val ms = (System.nanoTime() - it) / 1e6f
                    decodeMs = if (decodeMs == 0f) ms else decodeMs * 0.9f + ms * 0.1f
                }
                sentAt.keys.removeAll { it <= pts }
            }
        } catch (e: IllegalStateException) {
            Log.w(TAG, "decoder stopped working", e)
            failed = true
        }
    }

    companion object {
        private const val TAG = "ZapCast"
        /** What TV chip makers used before Android 11 had a standard key. */
        private val VENDOR_LOW_LATENCY_KEYS = listOf(
            "vdec-lowlatency",
            "vendor.low-latency.enable",
            "vendor.rtc-ext-dec-low-latency.enable",
        )

        private fun mimeOf(codec: VideoCodec) =
            if (codec == VideoCodec.Hevc) MediaFormat.MIMETYPE_VIDEO_HEVC else MediaFormat.MIMETYPE_VIDEO_AVC

        /** Whether the device decodes HEVC in hardware; in software it is too slow to mirror with. */
        val hasHevc: Boolean by lazy {
            MediaCodecList(MediaCodecList.REGULAR_CODECS).codecInfos.any { c ->
                !c.isEncoder && c.supportedTypes.any { it.equals(MediaFormat.MIMETYPE_VIDEO_HEVC, true) } &&
                    if (Build.VERSION.SDK_INT >= 29) c.isHardwareAccelerated else !c.name.startsWith("OMX.google.")
            }
        }
    }
}
