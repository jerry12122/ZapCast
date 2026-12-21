package com.zapcast.android.media

import android.annotation.SuppressLint
import android.media.AudioAttributes
import android.media.AudioFormat
import android.media.AudioPlaybackCaptureConfiguration
import android.media.AudioRecord
import android.media.MediaCodec
import android.media.MediaCodecInfo
import android.media.MediaFormat
import android.media.projection.MediaProjection
import android.os.Build
import java.util.concurrent.atomic.AtomicBoolean

/** System audio capture (API 29+) encoded as Opus 48 kHz stereo 10 ms frames. */
class AudioCapture(
    private val projection: MediaProjection,
    private val onPacket: (data: ByteArray, ptsUs: Long) -> Unit,
) {
    private val running = AtomicBoolean(false)
    private var record: AudioRecord? = null
    private var encoder: MediaCodec? = null

    @SuppressLint("MissingPermission")
    fun start(): Boolean {
        if (Build.VERSION.SDK_INT < 29) return false
        return try {
            val cfg = AudioPlaybackCaptureConfiguration.Builder(projection)
                .addMatchingUsage(AudioAttributes.USAGE_MEDIA)
                .addMatchingUsage(AudioAttributes.USAGE_GAME)
                .addMatchingUsage(AudioAttributes.USAGE_UNKNOWN)
                .build()
            val format = AudioFormat.Builder()
                .setEncoding(AudioFormat.ENCODING_PCM_16BIT)
                .setSampleRate(48_000)
                .setChannelMask(AudioFormat.CHANNEL_IN_STEREO)
                .build()
            val min = AudioRecord.getMinBufferSize(48_000, AudioFormat.CHANNEL_IN_STEREO, AudioFormat.ENCODING_PCM_16BIT)
            val rec = AudioRecord.Builder()
                .setAudioFormat(format)
                .setBufferSizeInBytes(min.coerceAtLeast(48_000))
                .setAudioPlaybackCaptureConfig(cfg)
                .build()
            val encFormat = MediaFormat.createAudioFormat(MediaFormat.MIMETYPE_AUDIO_OPUS, 48_000, 2).apply {
                setInteger(MediaFormat.KEY_BIT_RATE, 128_000)
                setInteger(MediaFormat.KEY_MAX_INPUT_SIZE, 4096)
            }
            val enc = MediaCodec.createEncoderByType(MediaFormat.MIMETYPE_AUDIO_OPUS)
            enc.configure(encFormat, null, null, MediaCodec.CONFIGURE_FLAG_ENCODE)
            enc.start()
            rec.startRecording()
            record = rec
            encoder = enc
            running.set(true)
            Thread({ loop() }, "zapcast-audio-cap").start()
            true
        } catch (_: Exception) {
            false
        }
    }

    fun stop() {
        running.set(false)
        try { record?.stop() } catch (_: Exception) {}
        try { record?.release() } catch (_: Exception) {}
        try { encoder?.stop() } catch (_: Exception) {}
        try { encoder?.release() } catch (_: Exception) {}
        record = null
        encoder = null
    }

    private fun loop() {
        val rec = record ?: return
        val enc = encoder ?: return
        val pcm = ByteArray(480 * 2 * 2) // 10 ms stereo 16-bit
        val info = MediaCodec.BufferInfo()
        var pts = 0L
        while (running.get()) {
            val n = rec.read(pcm, 0, pcm.size)
            if (n <= 0) continue
            val inIx = enc.dequeueInputBuffer(10_000)
            if (inIx >= 0) {
                val buf = enc.getInputBuffer(inIx)!!
                buf.clear()
                buf.put(pcm, 0, n)
                enc.queueInputBuffer(inIx, 0, n, pts, 0)
                pts += 10_000
            }
            while (true) {
                val outIx = enc.dequeueOutputBuffer(info, 0)
                if (outIx < 0) break
                if (info.flags and MediaCodec.BUFFER_FLAG_CODEC_CONFIG == 0 && info.size > 0) {
                    val out = enc.getOutputBuffer(outIx)!!
                    val bytes = ByteArray(info.size)
                    out.position(info.offset)
                    out.get(bytes)
                    onPacket(bytes, info.presentationTimeUs)
                }
                enc.releaseOutputBuffer(outIx, false)
            }
        }
    }
}
