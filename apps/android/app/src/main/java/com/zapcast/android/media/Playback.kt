package com.zapcast.android.media

import android.util.Log
import android.view.Surface
import com.zapcast.protocol.Frame
import com.zapcast.protocol.IncomingStart
import com.zapcast.protocol.VideoCodec

/**
 * Turns the received stream into picture and sound. The stream arrives on the network threads
 * while the surface comes and goes on the UI thread, in either order.
 */
class Playback(private val onUnplayable: (IncomingStart) -> Unit) {
    private var surface: Surface? = null
    @Volatile private var info: IncomingStart? = null
    private var decoder: VideoDecoder? = null
    private var needKeyframe = true
    private val audioLock = Any()
    private var audio: AudioPlayer? = null
    private var audioFailed = false

    @Synchronized
    fun setSurface(s: Surface?) {
        stopVideo()
        surface = s
    }

    /** A new cast, or the current one changing size or codec. */
    @Synchronized
    fun begin(info: IncomingStart) {
        stopVideo()
        this.info = info
    }

    /** Returns false when only a keyframe will get the picture going (again). */
    @Synchronized
    fun video(frame: Frame, codec: VideoCodec): Boolean {
        val surface = surface ?: return false
        val info = info ?: return false
        if (decoder?.let { it.failed || it.codec != codec } == true) stopVideo()
        if (needKeyframe && !frame.keyframe) return false
        val dec = decoder ?: open(surface, info, codec, frame.data) ?: return false
        needKeyframe = !dec.queue(frame.data, frame.ptsUs, frame.keyframe)
        return !needKeyframe
    }

    private fun open(surface: Surface, info: IncomingStart, codec: VideoCodec, keyframe: ByteArray): VideoDecoder? {
        val (csd0, csd1) = Nal.extractCsd(keyframe, codec == VideoCodec.Hevc)
        if (csd0 == null) return null
        val dec = VideoDecoder(surface, codec, info.width, info.height)
        return try {
            dec.start(csd0, csd1)
            decoder = dec
            dec
        } catch (e: Exception) {
            Log.e("ZapCast", "no decoder for ${info.width}x${info.height} ${codec.wire}", e)
            onUnplayable(info)
            null
        }
    }

    fun audio(frame: Frame) = synchronized(audioLock) {
        if (info == null || audioFailed) return
        val p = audio ?: AudioPlayer().also {
            try {
                it.start()
                audio = it
            } catch (e: Exception) {
                Log.e("ZapCast", "no sound", e)
                it.stop()
                audioFailed = true
                return
            }
        }
        p.queue(frame.data, frame.ptsUs)
    }

    fun end() {
        synchronized(this) {
            info = null
            stopVideo()
        }
        synchronized(audioLock) {
            audio?.stop()
            audio = null
            audioFailed = false
        }
    }

    fun describe(): String = decoder?.let { "${it.name}  %.0f ms".format(it.decodeMs) } ?: ""

    private fun stopVideo() {
        decoder?.stop()
        decoder = null
        needKeyframe = true
    }
}
