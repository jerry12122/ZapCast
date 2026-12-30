package com.zapcast.protocol

import kotlin.test.Test
import kotlin.test.assertContentEquals
import kotlin.test.assertEquals
import kotlin.test.assertFalse
import kotlin.test.assertNotNull
import kotlin.test.assertTrue

class ProtocolVectorsTest {
    private val vectors: Map<String, String> by lazy {
        val text = javaClass.classLoader.getResource("rust-vectors.txt")!!.readText()
        text.lineSequence()
            .filter { it.contains(' ') || it.contains('=') }
            .mapNotNull { line ->
                when {
                    line.startsWith("HELLO_LINE ") -> "HELLO_LINE" to line.removePrefix("HELLO_LINE ")
                    line.startsWith("WELCOME_LINE ") -> "WELCOME_LINE" to line.removePrefix("WELCOME_LINE ")
                    line.startsWith("START_LINE ") -> "START_LINE" to line.removePrefix("START_LINE ")
                    line.startsWith("STARTOK_LINE ") -> "STARTOK_LINE" to line.removePrefix("STARTOK_LINE ")
                    line.startsWith("STATS_LINE ") -> "STATS_LINE" to line.removePrefix("STATS_LINE ")
                    line.startsWith("KF_LINE ") -> "KF_LINE" to line.removePrefix("KF_LINE ")
                    line.startsWith("TXT ") -> {
                        val rest = line.removePrefix("TXT ")
                        val eq = rest.indexOf('=')
                        "TXT_${rest.substring(0, eq)}" to rest.substring(eq + 1)
                    }
                    else -> {
                        val sp = line.indexOf(' ')
                        if (sp <= 0) null else line.substring(0, sp) to line.substring(sp + 1)
                    }
                }
            }.toMap()
    }

    @Test
    fun headerMatchesRustBytes() {
        val h = Header(
            kind = StreamKind.Video,
            sessionId = 0x01020304,
            packetSeq = 7,
            frameId = 3,
            ptsUs = 0x0102030405060708,
            fragIdx = 1,
            fragCount = 2,
            flags = Packet.FLAG_KEYFRAME,
        )
        assertEquals(vectors.getValue("HEADER"), Hex.encode(h.toBytes()))
        val (parsed, payload) = Header.parse(h.toBytes() + byteArrayOf(1, 2))
        assertEquals(h, parsed)
        assertContentEquals(byteArrayOf(1, 2), payload)
    }

    @Test
    fun packetizerMatchesRustPlaintext() {
        val p = Packetizer(9)
        val data = ByteArray(2500) { it.toByte() }
        val pkts = p.packetize(StreamKind.Video, 1000, true, data)
        assertEquals(vectors.getValue("PLAIN_PKT_COUNT").toInt(), pkts.size)
        assertEquals(vectors.getValue("PLAIN_PKT_0"), Hex.encode(pkts[0]))
        assertEquals(vectors.getValue("PLAIN_PKT_1"), Hex.encode(pkts[1]))
        assertEquals(vectors.getValue("PLAIN_PKT_2"), Hex.encode(pkts[2]))
        val r = Reassembler()
        r.setSession(9)
        var frame: Frame? = null
        for (pkt in pkts.reversed()) {
            val (h, pl) = Header.parse(pkt)
            frame = r.push(h, pl) ?: frame
        }
        assertNotNull(frame)
        assertContentEquals(data, frame!!.data)
        assertTrue(frame.keyframe)
    }

    @Test
    fun encryptedPacketizerSetsFlagBeforeAead() {
        val p = Packetizer(9, encrypted = true)
        val pkts = p.packetize(StreamKind.Audio, 2000, false, "opus-frame".toByteArray())
        assertEquals(vectors.getValue("ENC_AUDIO_PRE"), Hex.encode(pkts[0]))
    }

    @Test
    fun pairingMatchesRustHmac() {
        val key = Pairing.deriveKey("1234", "aabbccdd", "pub-1")
        assertEquals(vectors.getValue("PAIR_KEY"), Hex.encode(key))
        assertEquals(vectors.getValue("PAIR_PROOF"), Pairing.proof(key, "aabbccdd"))
        assertEquals(
            vectors.getValue("MSG_MAC"),
            Pairing.messageMac(key, "conn-nonce", """{"type":"stop"}""".toByteArray()),
        )
        assertNotNull(Pairing.verifyProof("1234", "aabbccdd", "pub-1", Pairing.proof(key, "aabbccdd")))
        assertEquals(null, Pairing.verifyProof("1235", "aabbccdd", "pub-1", Pairing.proof(key, "aabbccdd")))
    }

    @Test
    fun envelopesMatchSerdeJson() {
        val hello = Envelope.plain(
            Message.Hello(
                1, 1, "android-1", "Pixel",
                listOf("hevc", "h264", "opus", "enc-v1", "cursor-overlay"),
            ),
        )
        assertEquals(vectors.getValue("HELLO_LINE") + "\n", hello.toLine())
        assertEquals(vectors.getValue("HELLO_MAC_INPUT"), Hex.encode(hello.msg.macInput()))

        val welcome = Envelope.plain(
            Message.Welcome(1, 1, "客廳電視 ZapCast", listOf("hevc", "h264", "opus", "enc-v1"), "n1", null),
        )
        assertEquals(vectors.getValue("WELCOME_LINE") + "\n", welcome.toLine())

        val start = Envelope.plain(
            Message.Start(VideoCodec.H264, 1280, 720, 30, 4000, true, "screen", 1),
        )
        assertEquals(vectors.getValue("START_LINE") + "\n", start.toLine())
        assertEquals(vectors.getValue("START_MAC_INPUT"), String(start.msg.macInput()))

        val startOk = Envelope.plain(Message.StartOk(54321, 99, "ab".repeat(32), 1))
        assertEquals(vectors.getValue("STARTOK_LINE") + "\n", startOk.toLine())

        val stats = Envelope(Message.Stats(1.5f, 15000, 60.0f), "ab")
        assertEquals(vectors.getValue("STATS_LINE") + "\n", stats.toLine())

        assertEquals(vectors.getValue("KF_LINE") + "\n", Envelope.plain(Message.KeyframeRequest).toLine())

        val parsed = Envelope.fromLine(hello.toLine())
        assertEquals(hello.msg, parsed.msg)
    }

    @Test
    fun encryptionMatchesRustChaCha() {
        val dh = ByteArray(32) { 0x11 }
        val pairing = ByteArray(32) { 0x22 }
        val crypto = SessionCrypto.derive(dh, 0xAABBCCDD, pairing)
        val header = Header(StreamKind.Video, 0xAABBCCDD, 42, 1, 100, 0, 1, 0)
        val pkt = header.toBytes() + "hello-zapcast-media".toByteArray()
        val enc = crypto.encryptPacket(pkt)
        assertEquals(vectors.getValue("ENC_PKT"), Hex.encode(enc))
        val (plain, len) = crypto.decryptPacket(enc)
        assertEquals("hello-zapcast-media", String(plain, Packet.HEADER_LEN, len))

        val crypto2 = SessionCrypto.derive(dh, 0xAABBCCDD, null)
        val enc2 = crypto2.encryptPacket(pkt)
        assertEquals(vectors.getValue("ENC_PKT_NOPAIR"), Hex.encode(enc2))
    }

    @Test
    fun txtRoundtripMatchesRust() {
        val ad = Advert(
            "abc123", "客廳", 47800,
            listOf("hevc", "h264", "opus", "enc-v1", "cursor-overlay"),
            "Laptop", true, false,
        )
        val txt = ad.txt().toMap()
        assertEquals(vectors.getValue("TXT_name"), txt["name"])
        assertEquals(vectors.getValue("TXT_id"), txt["id"])
        assertEquals(vectors.getValue("TXT_proto"), txt["proto"])
        assertEquals(vectors.getValue("TXT_caps"), txt["caps"])
        assertEquals(vectors.getValue("TXT_state"), txt["state"])
        assertEquals(vectors.getValue("TXT_pin"), txt["pin"])
        assertEquals(vectors.getValue("TXT_airplay"), txt["airplay"])
        assertEquals(vectors.getValue("TXT_busy_by"), txt["busy_by"])
        val (back, proto) = Advert.parseTxt({ txt[it] }, 47800)
        assertEquals(ad, back)
        assertEquals(1, proto)
    }

    @Test
    fun x25519MatchesRfc7748() {
        val a = KeyPairX25519.fromPrivate(Hex.decode("77076d0a7318a57d3c16c17251b26645df4c2f87ebc0992ab177fba51db92c2a")!!)
        val peer = Hex.decode("de9edb7d7b7dc1b4d35b61c2ece435373f8343c85b78674dadfc7e146f882b4f")!!
        assertEquals("8520f0098930a754748b7ddcb43ef75a0dbf3a0d26381af4eba4a98eaa9b4e6a", Hex.encode(a.publicBytes))
        assertEquals("4a5d9d5ba4ce2de1728e3bf480350f25e07e21c947d19e3376f09b3c1e161742", Hex.encode(a.diffieHellman(peer)))
    }

    @Test
    fun x25519RoundtripAndWeakKeyRejected() {
        val a = KeyPairX25519.generate()
        val b = KeyPairX25519.generate()
        val sa = a.diffieHellman(b.publicBytes)
        val sb = b.diffieHellman(a.publicBytes)
        assertContentEquals(sa, sb)
        try {
            a.diffieHellman(ByteArray(32))
            throw AssertionError("all-zero peer key must fail")
        } catch (e: KeyExchangeException) {
            assertTrue(e.message!!.contains("contributory"))
        }
    }

    @Test
    fun replayWindowMatchesRust() {
        val w = ReplayWindow()
        assertTrue(w.accept(0))
        assertFalse(w.accept(0))
        assertTrue(w.accept(2))
        assertTrue(w.accept(1))
        assertFalse(w.accept(1))
        assertTrue(w.accept(200))
        assertFalse(w.accept(2))
        assertFalse(w.accept(200))
    }

    @Test
    fun encryptionNegotiationMatchesRust() {
        val stripped = listOf("hevc", "h264")
        assertTrue(mediaEncryptionEnabled(true, 1, 1, stripped, stripped))
        assertFalse(mediaEncryptionEnabled(false, 1, 1, stripped, stripped))
        assertFalse(mediaEncryptionEnabled(true, 1, 0, stripped, stripped))
        assertTrue(mediaEncryptionEnabled(false, 1, 1, listOf("enc-v1"), listOf("enc-v1")))
    }

    @Test
    fun cursorWireRoundtrip() {
        val pixels = byteArrayOf(1, 2, 3, 4)
        val shape = CursorShape(CursorShape.computeId(1, 1, 0, 0, pixels), 1, 1, 0, 0, pixels)
        val upd = CursorUpdate(50, 10, 20, true, shape)
        val back = CursorUpdate.fromBytes(upd.toBytes())
        assertEquals(upd.ptsUs, back!!.ptsUs)
        assertEquals(10, back.x)
        assertEquals(20, back.y)
        assertTrue(back.visible)
        assertContentEquals(pixels, back.shape!!.pixels)
    }
}
