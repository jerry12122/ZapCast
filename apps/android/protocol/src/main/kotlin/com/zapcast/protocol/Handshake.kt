package com.zapcast.protocol

import java.net.InetAddress
import java.net.InetSocketAddress
import java.security.SecureRandom
import java.util.concurrent.atomic.AtomicBoolean

data class PublisherIdentity(
    val deviceId: String,
    val name: String,
    val caps: List<String> = Zapcast.localCaps(),
)

data class ViewerIdentity(
    val deviceId: String,
    val name: String,
    val caps: List<String> = Zapcast.localCaps(),
    val pinMode: PinMode = PinMode.Off,
    val fixedPin: String = "",
    val trusted: TrustStore = TrustStore(),
    val confirmRequired: Boolean = false,
)

data class CastParams(
    val codec: VideoCodec,
    val width: Int,
    val height: Int,
    val fps: Int,
    val bitrateKbps: Int,
    val audio: Boolean,
    val sourceLabel: String,
)

sealed class PublisherEvent {
    data object Connecting : PublisherEvent()
    data class NeedPin(val wrong: Boolean) : PublisherEvent()
    data object WaitingAccept : PublisherEvent()
    data class Casting(val sessionId: Long, val encrypted: Boolean) : PublisherEvent()
    data class Stats(val lossPct: Float, val recvKbps: Int, val fps: Float, val rttMs: Float?) : PublisherEvent()
    data object KeyframeRequest : PublisherEvent()
    data class Ended(val reason: String, val preemptedBy: String? = null) : PublisherEvent()
    data class Paired(val viewerId: String, val viewerName: String, val key: ByteArray) : PublisherEvent()
}

/**
 * Publisher-side handshake and session control, matching `zapcast-app` publisher.rs.
 * Media sending is left to the caller after [Casting].
 */
class PublisherSession(
    private val identity: PublisherIdentity,
    private val host: String,
    private val port: Int,
    private val viewerId: String,
    private val viewerName: String,
    private val trusted: TrustStore,
    private val onEvent: (PublisherEvent) -> Unit,
) {
    private val stop = AtomicBoolean(false)
    @Volatile private var pinReply: String? = null
    @Volatile private var pinReady = false
    @Volatile var conn: Conn? = null
        private set
    @Volatile var sender: MediaSender? = null
        private set
    @Volatile var pairingKey: ByteArray? = null
        private set

    fun submitPin(pin: String?) {
        pinReply = pin
        pinReady = true
    }

    fun stop() {
        stop.set(true)
        try { conn?.send(Message.Stop) } catch (_: Exception) {}
        sender?.close()
        conn?.shutdown()
    }

    fun run(params: CastParams) = run { params }

    fun run(paramsFor: (viewerCaps: List<String>) -> CastParams) {
        onEvent(PublisherEvent.Connecting)
        val c = try {
            Conn.connect(host, port, 5_000)
        } catch (e: Exception) {
            onEvent(PublisherEvent.Ended("連不上 $viewerName：${e.message}"))
            return
        }
        conn = c
        try {
            handshakeAndCast(c, paramsFor)
        } catch (e: Exception) {
            if (!stop.get()) onEvent(PublisherEvent.Ended(e.message ?: "連線中斷"))
        } finally {
            sender?.close()
            c.shutdown()
        }
    }

    private fun handshakeAndCast(conn: Conn, paramsFor: (List<String>) -> CastParams) {
        conn.setReadTimeout(10_000)
        conn.send(
            Message.Hello(
                Zapcast.PROTO_MAJOR, Zapcast.PROTO_MINOR,
                identity.deviceId, identity.name, identity.caps,
            ),
        )
        val welcome = when (val m = conn.recv()) {
            is Message.Welcome -> m
            is Message.Error -> throw IllegalStateException(m.message)
            else -> throw IllegalStateException("對方回應不正確")
        }
        if (compat(Zapcast.PROTO_MAJOR to Zapcast.PROTO_MINOR, welcome.protoMajor to welcome.protoMinor) == Compat.Incompatible) {
            throw IllegalStateException("版本不相容")
        }
        var pairing: ByteArray? = null
        if (welcome.pairNonce != null) {
            onEvent(PublisherEvent.NeedPin(false))
            val pin = waitPin() ?: throw IllegalStateException("已取消配對")
            val key = Pairing.deriveKey(pin.trim(), welcome.pairNonce, identity.deviceId)
            conn.send(Message.Pair(welcome.pairNonce, Pairing.proof(key, welcome.pairNonce)))
            when (val r = conn.recv()) {
                is Message.PairResult -> if (r.ok) {
                    conn.setAuth(key, welcome.pairNonce)
                    pairing = key
                    pairingKey = key
                    onEvent(PublisherEvent.Paired(viewerId, viewerName, key))
                } else {
                    onEvent(PublisherEvent.NeedPin(true))
                    throw IllegalStateException("配對被拒絕。請看接收端螢幕上的 PIN，再試一次。")
                }
                else -> throw IllegalStateException("配對失敗")
            }
        } else if (welcome.authNonce != null) {
            val key = trusted.key(viewerId)
                ?: throw IllegalStateException("對方記得這台裝置，但這台沒有配對紀錄。請在對方設定裡撤銷信任後重新配對")
            conn.setAuth(key, welcome.authNonce)
            pairing = key
            pairingKey = key
        }
        if (stop.get()) {
            conn.send(Message.Stop)
            onEvent(PublisherEvent.Ended("已停止"))
            return
        }
        onEvent(PublisherEvent.WaitingAccept)
        val params = paramsFor(welcome.caps)
        conn.send(
            Message.Start(
                params.codec, params.width, params.height, params.fps, params.bitrateKbps,
                params.audio, params.sourceLabel, Zapcast.PROTO_MINOR,
            ),
        )
        conn.setReadTimeout(200)
        val deadline = System.currentTimeMillis() + 70_000
        var lastPing = 0L
        var startOk: Message.StartOk? = null
        while (startOk == null) {
            if (stop.get()) {
                conn.send(Message.Stop)
                onEvent(PublisherEvent.Ended("已停止"))
                return
            }
            if (System.currentTimeMillis() > deadline) throw IllegalStateException("對方沒有回應")
            if (System.currentTimeMillis() - lastPing >= 1_000) {
                conn.send(Message.Ping(nowUs()))
                lastPing = System.currentTimeMillis()
            }
            try {
                when (val m = conn.recv()) {
                    is Message.StartOk -> startOk = m
                    is Message.Rejected -> throw IllegalStateException("對方拒絕：${m.reason}")
                    is Message.Preempted -> {
                        onEvent(PublisherEvent.Ended("已被 ${m.by} 搶佔", m.by))
                        return
                    }
                    is Message.Error -> throw IllegalStateException("對方錯誤：${m.message}")
                    is Message.Ping -> conn.send(Message.Pong(m.t1, nowUs(), nowUs()))
                    else -> {}
                }
            } catch (e: SignalError) {
                if (!isTimeout(e)) throw e
            }
        }
        val ok = startOk!!
        val peerMinor = authenticatedPeerMinor(welcome.protoMinor, ok.protoMinor)
        val useEnc = mediaEncryptionEnabled(pairing != null, Zapcast.PROTO_MINOR, peerMinor, identity.caps, welcome.caps)
        val crypto = if (useEnc) {
            val hex = ok.encPubkey ?: throw IllegalStateException("對方要求媒體加密，但沒有提供公鑰")
            val peer = pubkeyFromHex(hex) ?: throw IllegalStateException("對方的媒體加密公鑰無效")
            val kp = KeyPairX25519.generate()
            val shared = kp.diffieHellman(peer)
            conn.send(Message.EncryptionReady(pubkeyToHex(kp.publicBytes)))
            waitViewerMediaReady(conn)
            SessionCrypto.derive(shared, ok.sessionId, pairing)
        } else null

        val localIp = try { conn.localAddress().address } catch (_: Exception) { null }
        val media = MediaSender(localIp, InetSocketAddress(host, ok.udpPort), ok.sessionId, crypto)
        sender = media
        onEvent(PublisherEvent.Casting(ok.sessionId, crypto != null))

        conn.setReadTimeout(200)
        var lastHeard = System.currentTimeMillis()
        lastPing = 0L
        val clock = ClockSync()
        while (!stop.get()) {
            if (System.currentTimeMillis() - lastPing >= 1_000) {
                conn.send(Message.Ping(nowUs()))
                lastPing = System.currentTimeMillis()
            }
            try {
                when (val m = conn.recv()) {
                    Message.KeyframeRequest -> {
                        lastHeard = System.currentTimeMillis()
                        onEvent(PublisherEvent.KeyframeRequest)
                    }
                    is Message.Ping -> {
                        lastHeard = System.currentTimeMillis()
                        conn.send(Message.Pong(m.t1, nowUs(), nowUs()))
                    }
                    is Message.Pong -> {
                        lastHeard = System.currentTimeMillis()
                        clock.add(clockSample(m.t1, m.t2, m.t3, nowUs()))
                    }
                    is Message.Stats -> {
                        lastHeard = System.currentTimeMillis()
                        onEvent(PublisherEvent.Stats(m.lossPct, m.recvKbps, m.fps, clock.rttUs()?.let { it / 1000f }))
                    }
                    is Message.Preempted -> {
                        onEvent(PublisherEvent.Ended("已被 ${m.by} 搶佔", m.by))
                        return
                    }
                    is Message.Rejected -> {
                        onEvent(PublisherEvent.Ended(m.reason))
                        return
                    }
                    is Message.Error -> {
                        onEvent(PublisherEvent.Ended(m.message))
                        return
                    }
                    Message.Stop -> {
                        onEvent(PublisherEvent.Ended("對方結束了投影"))
                        return
                    }
                    else -> lastHeard = System.currentTimeMillis()
                }
            } catch (e: SignalError) {
                if (isTimeout(e)) {
                    if (System.currentTimeMillis() - lastHeard > 5_000) {
                        onEvent(PublisherEvent.Ended("和對方的連線中斷"))
                        return
                    }
                } else {
                    onEvent(PublisherEvent.Ended("和對方的連線中斷"))
                    return
                }
            }
        }
        try { conn.send(Message.Stop) } catch (_: Exception) {}
        onEvent(PublisherEvent.Ended("已停止"))
    }

    private fun waitPin(): String? {
        pinReady = false
        pinReply = null
        val deadline = System.currentTimeMillis() + 120_000
        while (!stop.get() && System.currentTimeMillis() < deadline) {
            if (pinReady) return pinReply
            Thread.sleep(50)
        }
        return null
    }

    private fun waitViewerMediaReady(conn: Conn) {
        val deadline = System.currentTimeMillis() + 10_000
        conn.setReadTimeout(200)
        while (System.currentTimeMillis() < deadline) {
            if (stop.get()) throw IllegalStateException("已停止")
            try {
                when (val m = conn.recv()) {
                    is Message.Ping -> {
                        conn.send(Message.Pong(m.t1, nowUs(), nowUs()))
                        return
                    }
                    is Message.Pong, is Message.Stats, Message.KeyframeRequest -> return
                    Message.Stop -> throw IllegalStateException("對方結束了投影")
                    is Message.Rejected -> throw IllegalStateException("對方拒絕：${m.reason}")
                    is Message.Error -> throw IllegalStateException(m.message)
                    is Message.Preempted -> throw IllegalStateException("已被 ${m.by} 搶佔")
                    else -> {}
                }
            } catch (e: SignalError) {
                if (!isTimeout(e)) throw e
            }
        }
        throw IllegalStateException("對方沒有完成媒體加密握手")
    }
}

data class IncomingStart(
    val codec: VideoCodec,
    val width: Int,
    val height: Int,
    val fps: Int,
    val audio: Boolean,
    val publisherName: String,
    val publisherId: String,
)

interface ViewerCallbacks {
    fun onStandby(pin: String?)
    fun onNeedConfirm(name: String): Boolean
    fun onCasting(info: IncomingStart)
    /** Returns false when the picture could not be used and only a keyframe will help. */
    fun onVideo(frame: Frame, codec: VideoCodec): Boolean
    fun onAudio(frame: Frame)
    fun onCursor(update: CursorUpdate)
    fun onEnded()
    fun onBusyBy(name: String?)
    fun currentPin(): String?
    fun onPaired(deviceId: String, name: String, key: ByteArray) {}
    fun onStats(lossPct: Float, kbps: Int, fps: Float) {}
    fun onLog(message: String) {}
}

/**
 * Viewer listener: TCP signaling + UDP media, matching `zapcast-app` viewer.rs native path.
 */
class ViewerServer(
    private val identity: ViewerIdentity,
    private val callbacks: ViewerCallbacks,
    preferredPort: Int = Zapcast.DEFAULT_SIGNAL_PORT,
) {
    private val stop = AtomicBoolean(false)
    private val manager = SessionManager(identity.confirmRequired)
    private val server = Conn.listen(preferredPort)
    val port: Int = server.localPort
    private val nextId = java.util.concurrent.atomic.AtomicLong(1)
    private val peers = HashMap<Long, Peer>()
    @Volatile var busyBy: String? = null
        private set
    @Volatile var pairingPin: String? = null
        private set
    /** The session on screen; one that was just preempted may still have pictures in flight. */
    @Volatile private var onScreen = 0L

    fun start() {
        Thread({ acceptLoop() }, "zapcast-viewer-accept").apply { isDaemon = true; start() }
    }

    fun stop() {
        stop.set(true)
        try { server.close() } catch (_: Exception) {}
        livePeers().forEach { if (it is NativePeer) it.conn.shutdown() else it.end("接收端已關閉") }
    }

    /** Ends the current cast from this side, and says so to the sender. */
    fun endCast() {
        Thread { livePeers().forEach { it.end("對方結束了接收") } }.start()
    }

    private fun livePeers() = synchronized(peers) { peers.values.toList() }

    /** Whoever is casting, or asking to. */
    private interface Peer {
        /** Another cast takes the screen. */
        fun preempted(by: String)
        fun end(reason: String)
    }

    private class NativePeer(val conn: Conn) : Peer {
        override fun preempted(by: String) {
            try { conn.send(Message.Preempted(by)) } catch (_: Exception) {}
        }
        override fun end(reason: String) {
            try { conn.send(Message.Rejected(reason)) } catch (_: Exception) {}
            conn.shutdown()
        }
    }

    /**
     * A cast that arrives by another road (a browser) and takes its turn like the others.
     * [onOut] is told why when it loses the screen or is ended here. Always call [leave].
     */
    inner class Guest(private val name: String, onOut: (String) -> Unit) {
        private val id = nextId.getAndIncrement()
        private val peer = object : Peer {
            override fun preempted(by: String) = onOut("已被 $by 搶佔")
            override fun end(reason: String) = onOut(reason)
        }
        val onScreen get() = this@ViewerServer.onScreen == id

        /** Returns why not, or null when it may show. Can wait for someone to answer. */
        fun enter(): String? {
            synchronized(peers) { peers[id] = peer }
            val refused = admit(Source(id, ProtocolKind.Web, MediaKind.Mirror, name))
            if (refused == null) present(id, name)
            return refused
        }

        fun leave() = this@ViewerServer.leave(id)
    }

    /** Asks whether [src] may have the screen, and tells whoever had it. Returns why not. */
    private fun admit(src: Source): String? {
        fun preempt(a: SessionAction) {
            if (a is SessionAction.Preempt) synchronized(peers) { peers[a.old.id] }?.preempted(a.by)
        }
        for (a in manager.request(src)) {
            preempt(a)
            if (a is SessionAction.AskConfirm) {
                val answered = manager.answer(src.id, callbacks.onNeedConfirm(src.name))
                // Empty when someone else asked in the meantime.
                if (answered.none { it is SessionAction.Present }) return "對方拒絕了投影"
                answered.forEach(::preempt)
            }
        }
        return null
    }

    private fun present(id: Long, name: String) {
        busyBy = name
        callbacks.onBusyBy(name)
        onScreen = id
    }

    private fun leave(id: Long) {
        synchronized(peers) { peers.remove(id) }
        if (manager.ended(id).any { it is SessionAction.ShowStandby }) {
            busyBy = null
            callbacks.onBusyBy(null)
            callbacks.onEnded()
            callbacks.onStandby(callbacks.currentPin())
        }
    }

    fun answerConfirm(accept: Boolean) {
        // handled inline in session via callbacks.onNeedConfirm
    }

    private fun acceptLoop() {
        while (!stop.get()) {
            val sock = try {
                server.accept()
            } catch (_: Exception) {
                break
            }
            Thread({
                try {
                    handle(Conn.wrap(sock))
                } catch (e: Exception) {
                    callbacks.onLog("connection from ${sock.inetAddress?.hostAddress} ended: $e")
                }
            }, "zapcast-viewer-conn").apply { isDaemon = true; start() }
        }
    }

    private fun handle(conn: Conn) {
        conn.setReadTimeout(10_000)
        val hello = conn.recv() as? Message.Hello ?: run {
            conn.shutdown(); return
        }
        if (compat(Zapcast.PROTO_MAJOR to Zapcast.PROTO_MINOR, hello.protoMajor to hello.protoMinor) == Compat.Incompatible) {
            conn.send(Message.Error(ErrorCode.VersionIncompatible, "viewer speaks v${Zapcast.PROTO_MAJOR}, publisher v${hello.protoMajor}"))
            conn.shutdown(); return
        }
        var pairingKey: ByteArray? = null
        if (identity.pinMode != PinMode.Off) {
            val known = if (identity.pinMode == PinMode.Fixed) identity.trusted.key(hello.deviceId) else null
            if (known != null) {
                val nonce = Pairing.randomNonce()
                conn.send(
                    Message.Welcome(
                        Zapcast.PROTO_MAJOR, Zapcast.PROTO_MINOR, identity.name, identity.caps,
                        null, nonce,
                    ),
                )
                conn.setAuth(known, nonce)
                pairingKey = known
            } else {
                val pin = if (identity.pinMode == PinMode.Random) Pairing.randomPin() else identity.fixedPin
                pairingPin = pin
                callbacks.onStandby(pin)
                val nonce = Pairing.randomNonce()
                conn.send(
                    Message.Welcome(
                        Zapcast.PROTO_MAJOR, Zapcast.PROTO_MINOR, identity.name, identity.caps,
                        nonce, null,
                    ),
                )
                conn.setReadTimeout(120_000)
                val pair = conn.recv() as? Message.Pair ?: run {
                    pairingPin = null
                    conn.shutdown(); return
                }
                pairingPin = null
                val key = Pairing.verifyProof(pin, nonce, hello.deviceId, pair.proof)
                if (key != null) {
                    conn.send(Message.PairResult(true))
                    conn.setAuth(key, nonce)
                    pairingKey = key
                    if (identity.pinMode == PinMode.Fixed) {
                        identity.trusted.insert(hello.deviceId, hello.name, key)
                    }
                    callbacks.onPaired(hello.deviceId, hello.name, key)
                } else {
                    conn.send(Message.PairResult(false))
                    callbacks.onStandby(callbacks.currentPin())
                    conn.shutdown(); return
                }
            }
        } else {
            conn.send(
                Message.Welcome(
                    Zapcast.PROTO_MAJOR, Zapcast.PROTO_MINOR, identity.name, identity.caps,
                    null, null,
                ),
            )
        }
        conn.setReadTimeout(30_000)
        var start: Message.Start? = null
        while (start == null) {
            when (val m = conn.recv()) {
                is Message.Start -> start = m
                is Message.Ping -> conn.send(Message.Pong(m.t1, nowUs(), nowUs()))
                Message.Stop -> { conn.shutdown(); return }
                else -> {}
            }
        }
        val st = start!!
        if (!identity.caps.contains(st.codec.wire)) {
            conn.send(Message.Error(ErrorCode.CodecUnsupported, st.codec.wire))
            conn.shutdown(); return
        }
        val peerMinor = authenticatedPeerMinor(hello.protoMinor, st.protoMinor)
        val useEnc = mediaEncryptionEnabled(pairingKey != null, Zapcast.PROTO_MINOR, peerMinor, hello.caps, identity.caps)
        val id = nextId.getAndIncrement()
        synchronized(peers) { peers[id] = NativePeer(conn) }
        try {
            session(conn, id, hello, st, useEnc, pairingKey)
        } finally {
            leave(id)
            conn.shutdown()
        }
    }

    private fun session(
        conn: Conn,
        id: Long,
        hello: Message.Hello,
        start: Message.Start,
        useEncryption: Boolean,
        pairingKey: ByteArray?,
    ) {
        admit(Source(id, ProtocolKind.Native, MediaKind.Mirror, hello.name))?.let {
            conn.send(Message.Rejected(it))
            return
        }
        present(id, hello.name)
        val info = IncomingStart(start.codec, start.width, start.height, start.fps, start.audio, hello.name, hello.deviceId)
        callbacks.onCasting(info)

        val sessionId = SecureRandom().nextInt().toLong() and 0xffffffffL
        val media = if (useEncryption) MediaReceiver.bindAwaitingCrypto(sessionId) else MediaReceiver.bind(sessionId)
        val running = AtomicBoolean(true)
        val codecNow = arrayOf(start.codec)
        val decodedHint = longArrayOf(0)
        Thread({
            val gate = KeyframeGate()
            var last = -1L
            while (running.get()) {
                val frame = media.videoPoll(20)
                val now = nowUs() / 1000
                if (frame != null && onScreen == id) {
                    // Lost on the way or squeezed out of the queue, a missing number means a damaged picture.
                    if (last >= 0 && frame.frameId != ((last + 1) and 0xffffffffL)) gate.onDamage(now)
                    last = frame.frameId
                    if (callbacks.onVideo(frame, codecNow[0])) {
                        if (frame.keyframe) gate.onKeyframe()
                        decodedHint[0]++
                    } else {
                        gate.requestNow(now)
                    }
                }
                if (gate.poll(now, media.takeKeyframeLost())) {
                    try { conn.send(Message.KeyframeRequest) } catch (_: Exception) {}
                }
            }
        }, "zapcast-viewer-video").apply { isDaemon = true; start() }
        // Apart from the video, so that a slow picture does not make the sound stutter.
        Thread({
            while (running.get()) {
                media.audioPoll(20)?.let { if (onScreen == id) callbacks.onAudio(it) }
                media.cursorPoll()?.let { f -> CursorUpdate.fromBytes(f.data)?.let { callbacks.onCursor(it) } }
            }
        }, "zapcast-viewer-audio").apply { isDaemon = true; start() }

        try {
            if (useEncryption) {
                val kp = KeyPairX25519.generate()
                conn.send(Message.StartOk(media.port, sessionId, pubkeyToHex(kp.publicBytes), Zapcast.PROTO_MINOR))
                conn.setReadTimeout(500)
                val deadline = System.currentTimeMillis() + 10_000
                var attached = false
                while (System.currentTimeMillis() < deadline) {
                    try {
                        when (val m = conn.recv()) {
                            is Message.EncryptionReady -> {
                                val peer = pubkeyFromHex(m.pubkey)
                                if (peer == null) {
                                    conn.send(Message.Error(ErrorCode.AuthFailed, "invalid encryption public key"))
                                    return
                                }
                                val shared = try {
                                    kp.diffieHellman(peer)
                                } catch (_: Exception) {
                                    conn.send(Message.Error(ErrorCode.AuthFailed, "weak encryption public key"))
                                    return
                                }
                                media.setCrypto(SessionCrypto.derive(shared, sessionId, pairingKey))
                                attached = true
                                break
                            }
                            Message.Stop -> return
                            is Message.Ping -> conn.send(Message.Pong(m.t1, nowUs(), nowUs()))
                            else -> {}
                        }
                    } catch (e: SignalError) {
                        if (!isTimeout(e)) throw e
                    }
                }
                if (!attached) {
                    conn.send(Message.Error(ErrorCode.AuthFailed, "media encryption handshake timed out"))
                    return
                }
                conn.send(Message.Ping(nowUs()))
                conn.setReadTimeout(200)
            } else {
                conn.send(Message.StartOk(media.port, sessionId, null, Zapcast.PROTO_MINOR))
                conn.setReadTimeout(200)
            }

            var lastStats = System.currentTimeMillis()
            var lastPing = System.currentTimeMillis() - 10_000
            var lastHeard = System.currentTimeMillis()
            var framesAt = 0L
            val clock = ClockSync()
            while (!stop.get()) {
                val now = System.currentTimeMillis()
                if (now - lastPing >= 2_000) {
                    lastPing = now
                    conn.send(Message.Ping(nowUs()))
                }
                if (now - lastStats >= 1_000) {
                    val dt = (now - lastStats) / 1000f
                    lastStats = now
                    val stats = media.takeStats()
                    val total = decodedHint[0]
                    val fps = (total - framesAt) / dt
                    framesAt = total
                    val kbps = (stats.bytes * 8f / 1000f / dt).toInt()
                    val loss = stats.videoLoss.lossPct()
                    conn.send(Message.Stats(loss, kbps, fps))
                    if (onScreen == id) callbacks.onStats(loss, kbps, fps)
                }
                try {
                    when (val m = conn.recv()) {
                        Message.Stop, Message.SourceEnded -> {
                            callbacks.onLog("${hello.name} stopped casting")
                            return
                        }
                        is Message.Ping -> {
                            lastHeard = System.currentTimeMillis()
                            conn.send(Message.Pong(m.t1, nowUs(), nowUs()))
                        }
                        is Message.Pong -> {
                            lastHeard = System.currentTimeMillis()
                            clock.add(clockSample(m.t1, m.t2, m.t3, nowUs()))
                            clock.tick(2.0)
                        }
                        is Message.Reconfigure -> {
                            lastHeard = System.currentTimeMillis()
                            codecNow[0] = m.codec
                            if (onScreen == id) {
                                callbacks.onCasting(info.copy(codec = m.codec, width = m.width, height = m.height, fps = m.fps))
                            }
                        }
                        else -> lastHeard = System.currentTimeMillis()
                    }
                } catch (e: SignalError) {
                    if (!isTimeout(e) || System.currentTimeMillis() - lastHeard > 5_000) {
                        callbacks.onLog("lost ${hello.name}: ${e.message}")
                        return
                    }
                }
            }
        } finally {
            running.set(false)
            media.close()
        }
    }
}
