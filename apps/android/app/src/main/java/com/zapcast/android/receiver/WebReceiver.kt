package com.zapcast.android.receiver

import android.content.Context
import android.util.Log
import com.zapcast.android.NetUtil
import com.zapcast.android.R
import com.zapcast.android.media.Nal
import com.zapcast.protocol.Frame
import com.zapcast.protocol.IncomingStart
import com.zapcast.protocol.VideoCodec
import com.zapcast.protocol.ViewerCallbacks
import com.zapcast.protocol.ViewerServer
import com.zapcast.protocol.h264Size
import java.io.File
import java.io.IOException
import java.nio.ByteBuffer
import java.util.concurrent.Executors
import java.util.concurrent.atomic.AtomicReference

/** The page and WebRTC of the desktop app: `crates/zapcast-android`, which also documents the calls. */
object WebNative {
    /** An app built without `build-native.sh` does everything but this. */
    val available = try {
        System.loadLibrary("zapcast_android")
        true
    } catch (_: UnsatisfiedLinkError) {
        false
    }

    @JvmStatic external fun start(name: String, code: String?, dir: String, ips: String)
    @JvmStatic external fun stop()
    @JvmStatic external fun info(ip: String): String?
    @JvmStatic external fun qr(text: String): ByteArray
    @JvmStatic external fun next(ms: Int): Long
    @JvmStatic external fun name(cast: Long): String
    @JvmStatic external fun isCamera(cast: Long): Boolean
    @JvmStatic external fun live(cast: Long)
    @JvmStatic external fun keyframe(cast: Long)
    @JvmStatic external fun poll(cast: Long, ms: Int): ByteArray?
    @JvmStatic external fun close(cast: Long, rejected: Boolean, reason: String)
}

/** Takes casts from browsers: whoever scans the QR code on the standby screen. */
class WebReceiver(
    private val ctx: Context,
    private val viewer: ViewerServer,
    private val callbacks: ViewerCallbacks,
    private val deviceName: String,
    private val code: String?,
) {
    @Volatile private var stopped = false

    fun start() {
        // One after the other, or on a restart the old one could stop what the new one started.
        runner.execute(::serve)
    }

    fun stop() {
        stopped = true
    }

    private fun serve() {
        val dir = File(ctx.filesDir, "web").path
        var served = emptyList<String>()
        while (!stopped) {
            // The certificate names the addresses, and a TV is often on before its network is.
            val ips = NetUtil.ipv4Addresses()
            if (!served.containsAll(ips)) {
                WebNative.stop()
                served = try {
                    WebNative.start(deviceName, code, dir, ips.joinToString(","))
                    ips
                } catch (e: IOException) {
                    Log.w(TAG, "no browser casting", e)
                    emptyList()
                }
            }
            if (served.isEmpty()) {
                Thread.sleep(1_000)
                continue
            }
            val id = WebNative.next(500)
            if (id != 0L) Thread({ cast(id) }, "zapcast-web-cast").start()
        }
        WebNative.stop()
    }

    private fun cast(id: Long) {
        val given = WebNative.name(id).ifEmpty { ctx.getString(R.string.browser) }
        val name = if (WebNative.isCamera(id)) ctx.getString(R.string.camera_of, given) else given
        val over = AtomicReference<String?>()
        val guest = viewer.Guest(name) { over.compareAndSet(null, it) }
        var refused = false
        try {
            val why = guest.enter()
            if (why != null) {
                refused = true
                over.set(why)
                return
            }
            // What came in while someone made up their mind is old by now.
            while (WebNative.poll(id, 0)?.isNotEmpty() == true) Unit
            WebNative.live(id)
            play(id, guest, name, over)
        } catch (e: Exception) {
            Log.e(TAG, "browser cast failed", e)
            over.compareAndSet(null, e.toString())
        } finally {
            Log.i(TAG, "browser cast from $name ended: ${over.get() ?: "the browser left"}")
            guest.leave()
            WebNative.close(id, refused, over.get() ?: "")
        }
    }

    private fun play(id: Long, guest: ViewerServer.Guest, name: String, over: AtomicReference<String?>) {
        var size: Pair<Int, Int>? = null
        var count = 0L
        var frames = 0
        var bytes = 0
        var tick = System.currentTimeMillis()
        while (over.get() == null) {
            val e = WebNative.poll(id, 200) ?: return
            if (!guest.onScreen) continue
            val now = System.currentTimeMillis()
            if (now - tick >= 1_000) {
                val secs = (now - tick) / 1000f
                // WebRTC makes up for lost packets itself.
                callbacks.onStats(0f, (bytes * 8 / 1000f / secs).toInt(), frames / secs)
                tick = now
                frames = 0
                bytes = 0
            }
            if (e.size <= HEADER) continue
            bytes += e.size
            val frame = Frame(count++, ByteBuffer.wrap(e).getLong(1), e[0] == 'K'.code.toByte(), e.copyOfRange(HEADER, e.size))
            if (e[0] == 'A'.code.toByte()) {
                callbacks.onAudio(frame)
                continue
            }
            if (frame.keyframe) {
                val now = Nal.split(frame.data).firstOrNull { Nal.h264Type(it) == 7 }?.let(::h264Size)
                if (now != null && now != size) {
                    size = now
                    callbacks.onCasting(IncomingStart(VideoCodec.H264, now.first, now.second, 0, true, name, "web-$id"))
                }
            }
            if (size != null && callbacks.onVideo(frame, VideoCodec.H264)) frames++ else WebNative.keyframe(id)
        }
    }

    private companion object {
        const val TAG = "ZapCast"
        /** Kind and time, before the data. */
        const val HEADER = 9
        val runner = Executors.newSingleThreadExecutor()
    }
}
