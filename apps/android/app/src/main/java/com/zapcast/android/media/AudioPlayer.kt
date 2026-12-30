package com.zapcast.android.media

import android.media.AudioAttributes
import android.media.AudioFormat
import android.media.AudioTrack
import android.media.MediaCodec
import android.media.MediaFormat
import android.util.Log
import java.nio.ByteBuffer
import java.nio.ByteOrder
import java.util.concurrent.atomic.AtomicBoolean

class AudioPlayer {
    private var decoder: MediaCodec? = null
    private var track: AudioTrack? = null
    private var drainer: Thread? = null
    private val running = AtomicBoolean(false)
    @Volatile private var newestUs = 0L

    fun start() {
        val format = MediaFormat.createAudioFormat(MediaFormat.MIMETYPE_AUDIO_OPUS, 48_000, 2)
        format.setByteBuffer("csd-0", ByteBuffer.wrap(opusHead()))
        format.setByteBuffer("csd-1", ByteBuffer.wrap(preSkipNs()))
        format.setByteBuffer("csd-2", ByteBuffer.wrap(seekPreRollNs()))
        val dec = MediaCodec.createDecoderByType(MediaFormat.MIMETYPE_AUDIO_OPUS)
        dec.configure(format, null, null, 0)
        dec.start()
        decoder = dec
        val min = AudioTrack.getMinBufferSize(
            48_000,
            AudioFormat.CHANNEL_OUT_STEREO,
            AudioFormat.ENCODING_PCM_16BIT,
        )
        val tr = AudioTrack.Builder()
            .setAudioAttributes(
                AudioAttributes.Builder()
                    .setUsage(AudioAttributes.USAGE_MEDIA)
                    .setContentType(AudioAttributes.CONTENT_TYPE_MOVIE)
                    .build(),
            )
            .setAudioFormat(
                AudioFormat.Builder()
                    .setEncoding(AudioFormat.ENCODING_PCM_16BIT)
                    .setSampleRate(48_000)
                    .setChannelMask(AudioFormat.CHANNEL_OUT_STEREO)
                    .build(),
            )
            .setBufferSizeInBytes(min.coerceAtLeast(48_000 / 5))
            .setTransferMode(AudioTrack.MODE_STREAM)
            .build()
        tr.play()
        track = tr
        running.set(true)
        drainer = Thread({ drain() }, "zapcast-audio-play").apply { start() }
    }

    fun queue(opus: ByteArray, ptsUs: Long) {
        val dec = decoder ?: return
        val ix = try { dec.dequeueInputBuffer(5_000) } catch (_: Exception) { return }
        if (ix < 0) return
        try {
            val buf = dec.getInputBuffer(ix) ?: return
            buf.clear()
            buf.put(opus)
            dec.queueInputBuffer(ix, 0, opus.size, ptsUs, 0)
            newestUs = ptsUs
        } catch (e: RuntimeException) {
            Log.w("ZapCast", "sound packet skipped", e)
        }
    }

    fun stop() {
        running.set(false)
        // It must be out of the track and decoder before they are released.
        drainer?.join(500)
        try { track?.stop() } catch (_: Exception) {}
        try { track?.release() } catch (_: Exception) {}
        try { decoder?.stop() } catch (_: Exception) {}
        try { decoder?.release() } catch (_: Exception) {}
        track = null
        decoder = null
    }

    private fun drain() {
        val info = MediaCodec.BufferInfo()
        while (running.get()) {
            val dec = decoder ?: break
            val ix = try { dec.dequeueOutputBuffer(info, 10_000) } catch (_: Exception) { break }
            if (ix >= 0) {
                val buf = dec.getOutputBuffer(ix)
                // What piled up during a hiccup is left out, or the sound would stay behind for good.
                if (buf != null && info.size > 0 && newestUs - info.presentationTimeUs < MAX_BEHIND_US) {
                    val pcm = ByteArray(info.size)
                    buf.position(info.offset)
                    buf.get(pcm)
                    track?.write(pcm, 0, pcm.size)
                }
                dec.releaseOutputBuffer(ix, false)
            }
        }
    }

    companion object {
        private const val MAX_BEHIND_US = 200_000L

        fun opusHead(): ByteArray {
            val b = ByteBuffer.allocate(19).order(ByteOrder.LITTLE_ENDIAN)
            b.put("OpusHead".toByteArray(Charsets.US_ASCII))
            b.put(1) // version
            b.put(2) // channels
            b.putShort(312) // pre-skip
            b.putInt(48_000)
            b.putShort(0) // gain
            b.put(0) // mapping
            return b.array()
        }

        private fun preSkipNs(): ByteArray =
            ByteBuffer.allocate(8).order(ByteOrder.nativeOrder()).putLong(312L * 1_000_000_000L / 48_000L).array()

        private fun seekPreRollNs(): ByteArray =
            ByteBuffer.allocate(8).order(ByteOrder.nativeOrder()).putLong(80_000_000L).array()
    }
}
