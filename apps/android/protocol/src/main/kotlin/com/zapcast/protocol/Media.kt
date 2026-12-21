package com.zapcast.protocol

import java.net.DatagramPacket
import java.net.DatagramSocket
import java.net.InetAddress
import java.net.InetSocketAddress
import java.util.concurrent.ArrayBlockingQueue
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicLong

class MediaSender(
    bindIp: InetAddress?,
    private val dest: InetSocketAddress,
    sessionId: Long,
    crypto: SessionCrypto? = null,
) {
    private val sock = if (bindIp != null) DatagramSocket(InetSocketAddress(bindIp, 0)) else DatagramSocket()
    private val video = Packetizer(sessionId)
    private val audio = Packetizer(sessionId)
    private val cursor = Packetizer(sessionId)
    @Volatile private var crypto: SessionCrypto? = crypto
    var bytesSent: Long = 0
        private set

    init {
        sock.sendBufferSize = 4 shl 20
        if (crypto != null) setCrypto(crypto)
    }

    fun setCrypto(crypto: SessionCrypto) {
        video.setEncrypted(true)
        audio.setEncrypted(true)
        cursor.setEncrypted(true)
        this.crypto = crypto
    }

    fun isEncrypted(): Boolean = crypto != null

    @Synchronized
    fun send(kind: StreamKind, ptsUs: Long, keyframe: Boolean, data: ByteArray) {
        val p = when (kind) {
            StreamKind.Video -> video
            StreamKind.Audio -> audio
            StreamKind.Cursor -> cursor
        }
        val pkts = p.packetize(kind, ptsUs, keyframe, data)
        val c = crypto
        for (raw in pkts) {
            val pkt = if (c != null) c.encryptPacket(raw) else raw
            sock.send(DatagramPacket(pkt, pkt.size, dest))
            bytesSent += pkt.size
        }
    }

    fun close() {
        try { sock.close() } catch (_: Exception) {}
    }
}

data class RecvStats(
    val videoLoss: LossWindow,
    val bytes: Long,
    val framesDropped: Int,
    val keyframeLost: Boolean,
    val decryptFailures: Long,
    val replayDrops: Long,
)

class MediaReceiver private constructor(
    bindPort: Int,
    private val sessionId: Long,
    requireCrypto: Boolean,
    initialCrypto: SessionCrypto?,
) {
    private val sock = DatagramSocket(bindPort)
    val port: Int = sock.localPort
    private val stop = AtomicBoolean(false)
    private val packets = AtomicLong(0)
    private val videoQ = ArrayBlockingQueue<Frame>(8)
    private val audioQ = ArrayBlockingQueue<Frame>(64)
    private val cursorQ = ArrayBlockingQueue<Frame>(32)
    private val lock = Any()
    private val video = Reassembler().also { it.setSession(sessionId) }
    private val audio = Reassembler().also { it.setSession(sessionId) }
    private val cursor = Reassembler().also { it.setSession(sessionId) }
    private var bytes = 0L
    private var decryptFailures = 0L
    private var replayDrops = 0L
    private val videoReplay = ReplayWindow()
    private val audioReplay = ReplayWindow()
    private val cursorReplay = ReplayWindow()
    @Volatile private var crypto: SessionCrypto? = initialCrypto
    @Volatile private var requireCrypto = requireCrypto
    private val pending = ArrayDeque<ByteArray>()

    init {
        sock.receiveBufferSize = 8 shl 20
        sock.soTimeout = 200
        Thread({ loop() }, "zapcast-udp-recv").apply { isDaemon = true; start() }
    }

    fun videoPoll(timeoutMs: Long = 0): Frame? =
        if (timeoutMs <= 0) videoQ.poll() else videoQ.poll(timeoutMs, java.util.concurrent.TimeUnit.MILLISECONDS)

    fun audioPoll(timeoutMs: Long = 0): Frame? =
        if (timeoutMs <= 0) audioQ.poll() else audioQ.poll(timeoutMs, java.util.concurrent.TimeUnit.MILLISECONDS)

    fun cursorPoll(): Frame? = cursorQ.poll()

    fun packetsReceived(): Long = packets.get()

    fun isEncrypted(): Boolean = crypto != null

    fun setCrypto(crypto: SessionCrypto) {
        val held: List<ByteArray>
        synchronized(lock) {
            this.crypto = crypto
            this.requireCrypto = true
            held = pending.toList()
            pending.clear()
        }
        for (p in held) ingest(p)
    }

    fun takeStats(): RecvStats = synchronized(lock) {
        val (dropped, kf) = video.takeDropped()
        val st = RecvStats(video.takeLoss(), bytes, dropped, kf, decryptFailures, replayDrops)
        bytes = 0
        decryptFailures = 0
        replayDrops = 0
        st
    }

    fun close() {
        stop.set(true)
        try { sock.close() } catch (_: Exception) {}
    }

    private fun loop() {
        val buf = ByteArray(2048)
        while (!stop.get()) {
            val pkt = DatagramPacket(buf, buf.size)
            try {
                sock.receive(pkt)
            } catch (_: Exception) {
                continue
            }
            if (pkt.length < Packet.HEADER_LEN) continue
            val packet = buf.copyOf(pkt.length)
            val hold = synchronized(lock) {
                if (crypto == null && requireCrypto) {
                    if (pending.size >= 512) pending.removeFirst()
                    pending.addLast(packet)
                    true
                } else false
            }
            if (!hold) ingest(packet)
        }
    }

    private fun ingest(packet: ByteArray) {
        val c = crypto
        val plain: ByteArray
        val plainLen: Int
        if (c != null) {
            if (packet[28].toInt() and Packet.FLAG_ENCRYPTED == 0) {
                synchronized(lock) { decryptFailures++ }
                return
            }
            try {
                val (decoded, len) = c.decryptPacket(packet)
                plain = decoded
                plainLen = Packet.HEADER_LEN + len
            } catch (_: Exception) {
                synchronized(lock) { decryptFailures++ }
                return
            }
        } else if (requireCrypto) {
            return
        } else {
            plain = packet
            plainLen = packet.size
        }
        val parsed = try {
            Header.parse(plain, plainLen)
        } catch (_: Exception) {
            return
        }
        val (h, payload) = parsed
        packets.incrementAndGet()
        val frame = synchronized(lock) {
            if (h.flags and Packet.FLAG_ENCRYPTED != 0) {
                val window = when (h.kind) {
                    StreamKind.Video -> videoReplay
                    StreamKind.Audio -> audioReplay
                    StreamKind.Cursor -> cursorReplay
                }
                if (!window.accept(h.packetSeq)) {
                    replayDrops++
                    return
                }
            }
            bytes += packet.size
            when (h.kind) {
                StreamKind.Video -> video.push(h, payload)
                StreamKind.Audio -> audio.push(h, payload)
                StreamKind.Cursor -> cursor.push(h, payload)
            }
        } ?: return
        val q = when (h.kind) {
            StreamKind.Video -> videoQ
            StreamKind.Audio -> audioQ
            StreamKind.Cursor -> cursorQ
        }
        q.offer(frame)
    }

    companion object {
        fun bind(sessionId: Long, port: Int = 0) =
            MediaReceiver(port, sessionId, requireCrypto = false, initialCrypto = null)

        fun bindEncrypted(sessionId: Long, crypto: SessionCrypto, port: Int = 0) =
            MediaReceiver(port, sessionId, requireCrypto = true, initialCrypto = crypto)

        fun bindAwaitingCrypto(sessionId: Long, port: Int = 0) =
            MediaReceiver(port, sessionId, requireCrypto = true, initialCrypto = null)
    }
}
