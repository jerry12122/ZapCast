package com.zapcast.protocol

import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicReference
import kotlin.test.Test
import kotlin.test.assertContentEquals
import kotlin.test.assertTrue

class HandshakeLoopbackTest {
    @Test
    fun publisherAndViewerExchangeEncryptedVideo() {
        val video = AtomicReference<ByteArray>()
        val casting = CountDownLatch(1)
        val got = CountDownLatch(1)
        val callbacks = object : ViewerCallbacks {
            override fun onStandby(pin: String?) {}
            override fun onNeedConfirm(name: String) = true
            override fun onCasting(info: IncomingStart) { casting.countDown() }
            override fun onVideo(frame: Frame, codec: VideoCodec) {
                video.set(frame.data)
                got.countDown()
            }
            override fun onAudio(frame: Frame) {}
            override fun onCursor(update: CursorUpdate) {}
            override fun onEnded() {}
            override fun onBusyBy(name: String?) {}
            override fun currentPin(): String? = null
        }
        val viewer = ViewerServer(
            ViewerIdentity("view-1", "TV ZapCast"),
            callbacks,
            preferredPort = 0,
        )
        viewer.start()
        val ended = AtomicReference<String>()
        val pubReady = CountDownLatch(1)
        val pub = PublisherSession(
            PublisherIdentity("pub-1", "Phone"),
            "127.0.0.1",
            viewer.port,
            "view-1",
            "TV ZapCast",
            TrustStore(),
        ) { ev ->
            when (ev) {
                is PublisherEvent.Casting -> pubReady.countDown()
                is PublisherEvent.Ended -> ended.set(ev.reason)
                else -> {}
            }
        }
        val t = Thread {
            pub.run(CastParams(VideoCodec.H264, 640, 360, 30, 2000, false, "test"))
        }
        t.start()
        assertTrue(casting.await(8, TimeUnit.SECONDS), "viewer never entered casting")
        assertTrue(pubReady.await(8, TimeUnit.SECONDS), "publisher never entered casting: ${ended.get()}")
        val payload = ByteArray(3000) { it.toByte() }
        pub.sender!!.send(StreamKind.Video, 1_000, true, payload)
        assertTrue(got.await(5, TimeUnit.SECONDS), "viewer did not receive video")
        assertContentEquals(payload, video.get())
        pub.stop()
        viewer.stop()
        t.join(2000)
    }

    @Test
    fun pinPairingThenEncryptedCast() {
        val pin = "4321"
        val got = CountDownLatch(1)
        val callbacks = object : ViewerCallbacks {
            override fun onStandby(pin: String?) {}
            override fun onNeedConfirm(name: String) = true
            override fun onCasting(info: IncomingStart) {}
            override fun onVideo(frame: Frame, codec: VideoCodec) { got.countDown() }
            override fun onAudio(frame: Frame) {}
            override fun onCursor(update: CursorUpdate) {}
            override fun onEnded() {}
            override fun onBusyBy(name: String?) {}
            override fun currentPin(): String? = pin
        }
        val viewer = ViewerServer(
            ViewerIdentity("view-pin", "PIN TV", pinMode = PinMode.Fixed, fixedPin = pin),
            callbacks,
            preferredPort = 0,
        )
        viewer.start()
        val pubReady = CountDownLatch(1)
        val pub = PublisherSession(
            PublisherIdentity("pub-pin", "Phone"),
            "127.0.0.1",
            viewer.port,
            "view-pin",
            "PIN TV",
            TrustStore(),
        ) { ev ->
            when (ev) {
                is PublisherEvent.NeedPin -> { /* submitted below */ }
                is PublisherEvent.Casting -> pubReady.countDown()
                else -> {}
            }
        }
        val t = Thread {
            pub.run(CastParams(VideoCodec.H264, 320, 240, 30, 1000, false, "pin"))
        }
        t.start()
        Thread.sleep(200)
        pub.submitPin(pin)
        assertTrue(pubReady.await(8, TimeUnit.SECONDS), "PIN handshake did not finish")
        pub.sender!!.send(StreamKind.Video, 2, true, byteArrayOf(9, 8, 7))
        assertTrue(got.await(5, TimeUnit.SECONDS))
        pub.stop()
        viewer.stop()
        t.join(2000)
    }
}
