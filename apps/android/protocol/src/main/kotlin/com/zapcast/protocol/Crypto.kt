package com.zapcast.protocol

import java.security.KeyFactory
import java.security.KeyPairGenerator
import java.security.PrivateKey
import java.security.PublicKey
import java.security.spec.PKCS8EncodedKeySpec
import java.security.spec.X509EncodedKeySpec
import javax.crypto.Cipher
import javax.crypto.KeyAgreement
import javax.crypto.Mac
import javax.crypto.spec.IvParameterSpec
import javax.crypto.spec.SecretKeySpec

class KeyExchangeException(message: String) : Exception(message)
class EncryptException(message: String) : Exception(message)
class DecryptException(message: String) : Exception(message)

enum class Direction(val id: Int) { Send(0), Recv(1) }

/** Ephemeral X25519 key pair, wire-compatible with `x25519-dalek`. */
class KeyPairX25519 private constructor(
    private val privateKey: PrivateKey,
    val publicBytes: ByteArray,
) {
    fun diffieHellman(peerPublic: ByteArray): ByteArray {
        if (peerPublic.size != 32) throw KeyExchangeException("peer public key must be 32 bytes")
        val shared = try {
            val peer = decodePublic(peerPublic)
            val ka = KeyAgreement.getInstance("X25519")
            ka.init(privateKey)
            ka.doPhase(peer, true)
            ka.generateSecret()
        } catch (e: Exception) {
            throw KeyExchangeException("peer public key is not contributory")
        }
        if (shared.size != 32 || shared.all { it == 0.toByte() }) {
            throw KeyExchangeException("peer public key is not contributory")
        }
        return shared
    }

    companion object {
        private val PKCS8_PREFIX = Hex.decode("302e020100300506032b656e04220420")!!
        private val SPKI_PREFIX = Hex.decode("302a300506032b656e032100")!!

        fun generate(): KeyPairX25519 {
            val gen = KeyPairGenerator.getInstance("X25519")
            val kp = gen.generateKeyPair()
            return KeyPairX25519(kp.private, encodePublic(kp.public))
        }

        fun fromPrivate(secret: ByteArray): KeyPairX25519 {
            require(secret.size == 32)
            val kf = KeyFactory.getInstance("X25519")
            val priv = kf.generatePrivate(PKCS8EncodedKeySpec(PKCS8_PREFIX + secret))
            // Derive public by DH with the base point via KeyPairGenerator is not available;
            // Java does not expose public from private easily. Callers that need a public
            // key should use generate(). This helper is unused on the wire path.
            return KeyPairX25519(priv, ByteArray(32))
        }

        fun encodePublic(pub: PublicKey): ByteArray {
            val enc = pub.encoded
            return enc.copyOfRange(enc.size - 32, enc.size)
        }

        fun decodePublic(raw: ByteArray): PublicKey {
            val kf = KeyFactory.getInstance("X25519")
            return kf.generatePublic(X509EncodedKeySpec(SPKI_PREFIX + raw))
        }
    }
}

fun pubkeyToHex(pk: ByteArray): String = Hex.encode(pk)

fun pubkeyFromHex(s: String): ByteArray? {
    val v = Hex.decode(s.trim()) ?: return null
    return if (v.size == 32) v else null
}

class SessionCrypto private constructor(
    private val key: ByteArray,
    val sessionId: Long,
) {
    fun nonce(kind: StreamKind, dir: Direction, packetSeq: Long): ByteArray {
        val n = ByteArray(12)
        n[0] = (sessionId ushr 24).toByte()
        n[1] = (sessionId ushr 16).toByte()
        n[2] = (sessionId ushr 8).toByte()
        n[3] = sessionId.toByte()
        n[4] = kind.id.toByte()
        n[5] = dir.id.toByte()
        n[8] = (packetSeq ushr 24).toByte()
        n[9] = (packetSeq ushr 16).toByte()
        n[10] = (packetSeq ushr 8).toByte()
        n[11] = packetSeq.toByte()
        return n
    }

    fun encryptPacket(packet: ByteArray): ByteArray {
        if (packet.size < Packet.HEADER_LEN) throw EncryptException("encryption failed")
        val out = packet.copyOf()
        out[28] = (out[28].toInt() or Packet.FLAG_ENCRYPTED).toByte()
        val header = out.copyOfRange(0, Packet.HEADER_LEN)
        val kind = StreamKind.fromId(header[3].toInt() and 0xff)
        val seq = be32(header, 8)
        val payload = out.copyOfRange(Packet.HEADER_LEN, out.size)
        val sealed = aead(Cipher.ENCRYPT_MODE, header, kind, seq, payload)
        return header + sealed
    }

    /** Returns plaintext payload length. Mutates [packet] in place to plaintext || leftover tag space. */
    fun decryptPacket(packet: ByteArray): Pair<ByteArray, Int> {
        if (packet.size < Packet.HEADER_LEN + Packet.AEAD_TAG_LEN) throw DecryptException("ciphertext too short")
        val header = packet.copyOfRange(0, Packet.HEADER_LEN)
        val kind = try {
            StreamKind.fromId(header[3].toInt() and 0xff)
        } catch (_: Exception) {
            throw DecryptException("authentication failed (tampered or wrong key)")
        }
        val seq = be32(header, 8)
        val sealed = packet.copyOfRange(Packet.HEADER_LEN, packet.size)
        val plain = try {
            aead(Cipher.DECRYPT_MODE, header, kind, seq, sealed)
        } catch (_: Exception) {
            throw DecryptException("authentication failed (tampered or wrong key)")
        }
        val out = header + plain
        return out to plain.size
    }

    private fun aead(mode: Int, header: ByteArray, kind: StreamKind, seq: Long, input: ByteArray): ByteArray {
        val cipher = Cipher.getInstance("ChaCha20-Poly1305")
        cipher.init(mode, SecretKeySpec(key, "ChaCha20"), IvParameterSpec(nonce(kind, Direction.Send, seq)))
        cipher.updateAAD(header)
        return cipher.doFinal(input)
    }

    companion object {
        private val HKDF_INFO = "zapcast-media-v1".toByteArray(Charsets.US_ASCII)

        fun derive(dhSecret: ByteArray, sessionId: Long, pairingKey: ByteArray?): SessionCrypto {
            val salt = ByteArray(64)
            System.arraycopy(dhSecret, 0, salt, 0, 32)
            if (pairingKey != null) System.arraycopy(pairingKey, 0, salt, 32, 32)
            val info = byteArrayOf(
                (sessionId ushr 24).toByte(),
                (sessionId ushr 16).toByte(),
                (sessionId ushr 8).toByte(),
                sessionId.toByte(),
            )
            val key = hkdfSha256(salt, HKDF_INFO, info, 32)
            return SessionCrypto(key, sessionId)
        }

        fun hkdfSha256(salt: ByteArray, ikm: ByteArray, info: ByteArray, length: Int): ByteArray {
            val prk = hmacSha256(salt, ikm)
            val out = ByteArray(length)
            var t = ByteArray(0)
            var offset = 0
            var counter = 1
            while (offset < length) {
                val mac = Mac.getInstance("HmacSHA256")
                mac.init(SecretKeySpec(prk, "HmacSHA256"))
                mac.update(t)
                mac.update(info)
                mac.update(counter.toByte())
                t = mac.doFinal()
                val n = minOf(t.size, length - offset)
                System.arraycopy(t, 0, out, offset, n)
                offset += n
                counter++
            }
            return out
        }

        fun hmacSha256(key: ByteArray, data: ByteArray): ByteArray {
            val mac = Mac.getInstance("HmacSHA256")
            mac.init(SecretKeySpec(if (key.isEmpty()) ByteArray(32) else key, "HmacSHA256"))
            return mac.doFinal(data)
        }

        private fun be32(buf: ByteArray, i: Int): Long =
            ((buf[i].toLong() and 0xff) shl 24) or
                ((buf[i + 1].toLong() and 0xff) shl 16) or
                ((buf[i + 2].toLong() and 0xff) shl 8) or
                (buf[i + 3].toLong() and 0xff)
    }
}

class ReplayWindow {
    private var highest: Long? = null
    private var seen: Long = 0 // lower 64 bits of the 128-bit window; 128 needs two longs
    private var seenHi: Long = 0

    fun accept(seq: Long): Boolean {
        val hi = highest
        if (hi == null) {
            highest = seq
            seen = 1
            seenHi = 0
            return true
        }
        return if (seqNewer(seq, hi)) {
            val shift = ((seq - hi) and 0xffffffffL).toInt()
            if (shift >= REPLAY_WINDOW) {
                seen = 1
                seenHi = 0
            } else {
                shiftLeft(shift)
                seen = seen or 1L
            }
            highest = seq
            true
        } else {
            val behind = ((hi - seq) and 0xffffffffL).toInt()
            if (behind == 0 || behind >= REPLAY_WINDOW) return false
            if (bitSet(behind)) return false
            setBit(behind)
            true
        }
    }

    private fun seqNewer(a: Long, b: Long) = ((a - b).toInt()) > 0

    private fun shiftLeft(shift: Int) {
        if (shift >= 128) {
            seen = 0
            seenHi = 0
            return
        }
        if (shift >= 64) {
            seenHi = seen shl (shift - 64)
            seen = 0
        } else if (shift > 0) {
            seenHi = (seenHi shl shift) or (seen ushr (64 - shift))
            seen = seen shl shift
        }
    }

    private fun bitSet(behind: Int): Boolean =
        if (behind < 64) (seen and (1L shl behind)) != 0L else (seenHi and (1L shl (behind - 64))) != 0L

    private fun setBit(behind: Int) {
        if (behind < 64) seen = seen or (1L shl behind) else seenHi = seenHi or (1L shl (behind - 64))
    }

    companion object {
        const val REPLAY_WINDOW = 128
    }
}
