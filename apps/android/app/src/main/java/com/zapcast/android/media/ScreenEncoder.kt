package com.zapcast.android.media

import android.hardware.display.DisplayManager
import android.hardware.display.VirtualDisplay
import android.media.MediaCodec
import android.media.MediaCodecInfo
import android.media.MediaFormat
import android.media.projection.MediaProjection
import android.os.Bundle
import android.util.DisplayMetrics
import android.view.Surface
import com.zapcast.protocol.VideoCodec
import java.util.concurrent.atomic.AtomicBoolean

class ScreenEncoder(
    private val projection: MediaProjection,
    private val metrics: DisplayMetrics,
    private val codec: VideoCodec,
    private val fps: Int,
    private val bitrateKbps: Int,
    private val maxHeight: Int,
    private val onPacket: (data: ByteArray, keyframe: Boolean, ptsUs: Long) -> Unit,
) {
    private var encoder: MediaCodec? = null
    private var display: VirtualDisplay? = null
    private var inputSurface: Surface? = null
    private val running = AtomicBoolean(false)
    var width: Int = 0
        private set
    var height: Int = 0
        private set
    private var csd: ByteArray = ByteArray(0)

    fun start() {
        val srcW = metrics.widthPixels
        val srcH = metrics.heightPixels
        val scale = if (srcH > maxHeight) maxHeight.toFloat() / srcH else 1f
        width = ((srcW * scale).toInt() and 1.inv()).coerceAtLeast(2)
        height = ((srcH * scale).toInt() and 1.inv()).coerceAtLeast(2)
        val mime = if (codec == VideoCodec.Hevc) MediaFormat.MIMETYPE_VIDEO_HEVC else MediaFormat.MIMETYPE_VIDEO_AVC
        val format = MediaFormat.createVideoFormat(mime, width, height).apply {
            setInteger(MediaFormat.KEY_COLOR_FORMAT, MediaCodecInfo.CodecCapabilities.COLOR_FormatSurface)
            setInteger(MediaFormat.KEY_BIT_RATE, bitrateKbps * 1000)
            setInteger(MediaFormat.KEY_FRAME_RATE, fps)
            setInteger(MediaFormat.KEY_I_FRAME_INTERVAL, 2)
            setInteger(MediaFormat.KEY_BITRATE_MODE, MediaCodecInfo.EncoderCapabilities.BITRATE_MODE_CBR)
            setInteger(MediaFormat.KEY_PRIORITY, 0)
            if (android.os.Build.VERSION.SDK_INT >= 29) {
                setInteger(MediaFormat.KEY_MAX_B_FRAMES, 0)
            }
            try {
                setInteger("latency", 0)
            } catch (_: Exception) {
            }
        }
        val enc = MediaCodec.createEncoderByType(mime)
        enc.configure(format, null, null, MediaCodec.CONFIGURE_FLAG_ENCODE)
        inputSurface = enc.createInputSurface()
        enc.start()
        encoder = enc
        display = projection.createVirtualDisplay(
            "zapcast-cast",
            width,
            height,
            metrics.densityDpi,
            DisplayManager.VIRTUAL_DISPLAY_FLAG_AUTO_MIRROR,
            inputSurface,
            null,
            null,
        )
        running.set(true)
        Thread({ drain() }, "zapcast-encoder").start()
    }

    fun requestKeyFrame() {
        try {
            encoder?.setParameters(Bundle().apply { putInt(MediaCodec.PARAMETER_KEY_REQUEST_SYNC_FRAME, 0) })
        } catch (_: Exception) {
        }
    }

    fun setBitrate(kbps: Int) {
        try {
            encoder?.setParameters(Bundle().apply { putInt(MediaCodec.PARAMETER_KEY_VIDEO_BITRATE, kbps * 1000) })
        } catch (_: Exception) {
        }
    }

    fun stop() {
        running.set(false)
        try { display?.release() } catch (_: Exception) {}
        try { encoder?.stop() } catch (_: Exception) {}
        try { encoder?.release() } catch (_: Exception) {}
        try { inputSurface?.release() } catch (_: Exception) {}
        display = null
        encoder = null
    }

    private fun drain() {
        val info = MediaCodec.BufferInfo()
        while (running.get()) {
            val enc = encoder ?: break
            val idx = try {
                enc.dequeueOutputBuffer(info, 10_000)
            } catch (_: Exception) {
                break
            }
            if (idx == MediaCodec.INFO_TRY_AGAIN_LATER) continue
            if (idx == MediaCodec.INFO_OUTPUT_FORMAT_CHANGED) continue
            if (idx < 0) continue
            val buf = enc.getOutputBuffer(idx)
            if (buf != null && info.size > 0) {
                val bytes = ByteArray(info.size)
                buf.position(info.offset)
                buf.get(bytes)
                val config = info.flags and MediaCodec.BUFFER_FLAG_CODEC_CONFIG != 0
                val key = info.flags and MediaCodec.BUFFER_FLAG_KEY_FRAME != 0
                if (config) {
                    csd = Nal.toAnnexB(bytes)
                } else {
                    val annex = Nal.toAnnexB(bytes)
                    val payload = if (key && csd.isNotEmpty() && !containsSps(annex)) csd + annex else annex
                    onPacket(payload, key, info.presentationTimeUs)
                }
            }
            enc.releaseOutputBuffer(idx, false)
        }
    }

    private fun containsSps(data: ByteArray): Boolean {
        val hevc = codec == VideoCodec.Hevc
        return Nal.split(data).any { if (hevc) Nal.hevcType(it) == 33 else Nal.h264Type(it) == 7 }
    }
}
