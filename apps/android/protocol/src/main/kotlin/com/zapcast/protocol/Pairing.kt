package com.zapcast.protocol

import java.security.SecureRandom
import javax.crypto.Mac
import javax.crypto.spec.SecretKeySpec

enum class PinMode { Off, Fixed, Random }

object Pairing {
    private val rng = SecureRandom()

    fun randomPin(): String = "%04d".format(rng.nextInt(10_000))

    fun randomNonce(): String {
        val b = ByteArray(16)
        rng.nextBytes(b)
        return Hex.encode(b)
    }

    fun isValidPin(pin: String): Boolean = pin.length == 4 && pin.all { it in '0'..'9' }

    fun hmac(key: ByteArray, parts: List<ByteArray>): ByteArray {
        val mac = Mac.getInstance("HmacSHA256")
        mac.init(SecretKeySpec(key, "HmacSHA256"))
        for (p in parts) mac.update(p)
        return mac.doFinal()
    }

    fun deriveKey(pin: String, nonce: String, publisherId: String): ByteArray =
        hmac(
            pin.toByteArray(Charsets.UTF_8),
            listOf(
                "zapcast-pair-v1".toByteArray(Charsets.US_ASCII),
                nonce.toByteArray(Charsets.UTF_8),
                publisherId.toByteArray(Charsets.UTF_8),
            ),
        )

    fun proof(key: ByteArray, nonce: String): String =
        Hex.encode(hmac(key, listOf("proof".toByteArray(Charsets.US_ASCII), nonce.toByteArray(Charsets.UTF_8))))

    fun verifyProof(pin: String, nonce: String, publisherId: String, proofHex: String): ByteArray? {
        val key = deriveKey(pin, nonce, publisherId)
        return if (constantEq(proof(key, nonce).toByteArray(), proofHex.toByteArray())) key else null
    }

    fun messageMac(key: ByteArray, connNonce: String, body: ByteArray): String =
        Hex.encode(
            hmac(
                key,
                listOf(
                    "msg".toByteArray(Charsets.US_ASCII),
                    connNonce.toByteArray(Charsets.UTF_8),
                    body,
                ),
            ),
        )

    fun verifyMessage(key: ByteArray, connNonce: String, body: ByteArray, macHex: String): Boolean =
        constantEq(messageMac(key, connNonce, body).toByteArray(), macHex.toByteArray())

    fun constantEq(a: ByteArray, b: ByteArray): Boolean {
        if (a.size != b.size) return false
        var acc = 0
        for (i in a.indices) acc = acc or (a[i].toInt() xor b[i].toInt())
        return acc == 0
    }
}

data class TrustedPeer(val name: String, val keyHex: String, val pairedAtUnix: Long)

class TrustStore {
    val peers: LinkedHashMap<String, TrustedPeer> = LinkedHashMap()

    fun key(deviceId: String): ByteArray? {
        val p = peers[deviceId] ?: return null
        val v = Hex.decode(p.keyHex) ?: return null
        return if (v.size == 32) v else null
    }

    fun insert(deviceId: String, name: String, key: ByteArray) {
        peers[deviceId] = TrustedPeer(name, Hex.encode(key), System.currentTimeMillis() / 1000)
    }

    fun revoke(deviceId: String): Boolean = peers.remove(deviceId) != null

    fun clear() = peers.clear()

    fun toJson(): String {
        val map = LinkedHashMap<String, JsonValue>()
        for ((id, p) in peers) {
            map[id] = Json.obj(
                "name" to Json.str(p.name),
                "key_hex" to Json.str(p.keyHex),
                "paired_at_unix" to Json.num(p.pairedAtUnix),
            )
        }
        return Json.stringify(Json.obj("peers" to JsonValue.Obj(map)))
    }

    companion object {
        fun fromJson(text: String): TrustStore {
            val store = TrustStore()
            if (text.isBlank()) return store
            val root = Json.parse(text) as? JsonValue.Obj ?: return store
            val peers = root.fields["peers"] as? JsonValue.Obj ?: return store
            for ((id, v) in peers.fields) {
                val o = v as? JsonValue.Obj ?: continue
                store.peers[id] = TrustedPeer(
                    o.str("name") ?: "",
                    o.str("key_hex") ?: "",
                    o.num("paired_at_unix")?.toLong() ?: 0L,
                )
            }
            return store
        }
    }
}
