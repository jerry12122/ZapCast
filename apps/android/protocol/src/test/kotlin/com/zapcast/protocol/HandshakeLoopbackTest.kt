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
            override fun onVideo(frame: Frame, codec: VideoCodec): Boolean {
                video.set(frame.data)
                got.countDown()
                return true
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
            override fun onVideo(frame: Frame, codec: VideoCodec): Boolean { got.countDown(); return true }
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

    @Test
    fun asksForKeyframesOnlyWhileTheyHelpAndCanEndTheCast() {
        val usable = java.util.concurrent.atomic.AtomicBoolean(false)
        val callbacks = object : ViewerCallbacks {
            override fun onStandby(pin: String?) {}
            override fun onNeedConfirm(name: String) = true
            override fun onCasting(info: IncomingStart) {}
            override fun onVideo(frame: Frame, codec: VideoCodec) = usable.get()
            override fun onAudio(frame: Frame) {}
            override fun onCursor(update: CursorUpdate) {}
            override fun onEnded() {}
            override fun onBusyBy(name: String?) {}
            override fun currentPin(): String? = null
        }
        val viewer = ViewerServer(ViewerIdentity("view-3", "TV"), callbacks, preferredPort = 0)
        viewer.start()
        val casting = CountDownLatch(1)
        val requests = java.util.concurrent.atomic.AtomicInteger()
        val ended = AtomicReference<String>()
        val pub = PublisherSession(PublisherIdentity("pub-3", "Phone"), "127.0.0.1", viewer.port, "view-3", "TV", TrustStore()) { ev ->
            when (ev) {
                is PublisherEvent.Casting -> casting.countDown()
                is PublisherEvent.KeyframeRequest -> requests.incrementAndGet()
                is PublisherEvent.Ended -> ended.set(ev.reason)
                else -> {}
            }
        }
        val t = Thread { pub.run(CastParams(VideoCodec.H264, 640, 360, 30, 2000, false, "test")) }
        t.start()
        assertTrue(casting.await(8, TimeUnit.SECONDS))
        val data = ByteArray(100)
        pub.sender!!.send(StreamKind.Video, 1, true, data)
        Thread.sleep(500)
        assertTrue(requests.get() == 1, "an unusable picture must be reported at once, got ${requests.get()}")
        usable.set(true)
        pub.sender!!.send(StreamKind.Video, 2, true, data)
        Thread.sleep(100)
        val before = requests.get()
        for (i in 3..22) { pub.sender!!.send(StreamKind.Video, i.toLong(), false, data); Thread.sleep(100) }
        assertTrue(requests.get() == before, "a healthy stream must not ask for keyframes")
        viewer.endCast()
        t.join(3000)
        assertTrue(ended.get()?.contains("結束了接收") == true, "sender was told: ${ended.get()}")
        viewer.stop()
    }

    @Test
    fun aBrowserCastAndANativeOneTakeTurns() {
        val answer = java.util.concurrent.atomic.AtomicBoolean(true)
        val standby = java.util.concurrent.atomic.AtomicInteger()
        val callbacks = object : ViewerCallbacks {
            override fun onStandby(pin: String?) {}
            override fun onNeedConfirm(name: String) = answer.get()
            override fun onCasting(info: IncomingStart) {}
            override fun onVideo(frame: Frame, codec: VideoCodec) = true
            override fun onAudio(frame: Frame) {}
            override fun onCursor(update: CursorUpdate) {}
            override fun onEnded() { standby.incrementAndGet() }
            override fun onBusyBy(name: String?) {}
            override fun currentPin(): String? = null
        }
        val viewer = ViewerServer(ViewerIdentity("view-4", "TV", confirmRequired = true), callbacks, preferredPort = 0)
        viewer.start()
        val casting = CountDownLatch(1)
        val pubEnded = AtomicReference<String>()
        val pub = PublisherSession(PublisherIdentity("pub-4", "Phone"), "127.0.0.1", viewer.port, "view-4", "TV", TrustStore()) { ev ->
            when (ev) {
                is PublisherEvent.Casting -> casting.countDown()
                is PublisherEvent.Ended -> pubEnded.set(ev.reason)
                else -> {}
            }
        }
        val t = Thread { pub.run(CastParams(VideoCodec.H264, 640, 360, 30, 2000, false, "test")) }
        t.start()
        assertTrue(casting.await(8, TimeUnit.SECONDS))

        val out = AtomicReference<String>()
        answer.set(false)
        val refused = viewer.Guest("Safari") { out.set(it) }
        assertTrue(refused.enter() != null && !refused.onScreen)
        refused.leave()
        assertTrue(t.isAlive && viewer.busyBy == "Phone", "a refused cast must not disturb the running one")

        answer.set(true)
        val guest = viewer.Guest("Safari") { out.set(it) }
        assertTrue(guest.enter() == null && guest.onScreen && viewer.busyBy == "Safari")
        t.join(3000)
        assertTrue(pubEnded.get()?.contains("Safari") == true, "sender was told: ${pubEnded.get()}")
        Thread.sleep(300)
        assertTrue(standby.get() == 0 && viewer.busyBy == "Safari", "the old cast must not clear the new one")

        viewer.endCast()
        Thread.sleep(200)
        assertTrue(out.get()?.contains("結束了接收") == true)
        guest.leave()
        assertTrue(standby.get() == 1 && viewer.busyBy == null)
        viewer.stop()
    }
}
