package com.zapcast.protocol

enum class VideoCodec(val wire: String) {
    Hevc("hevc"),
    H264("h264");

    companion object {
        fun fromWire(s: String): VideoCodec = when (s) {
            "hevc" -> Hevc
            "h264" -> H264
            else -> throw IllegalArgumentException("unknown codec $s")
        }
    }
}

enum class ErrorCode(val wire: String) {
    VersionIncompatible("version-incompatible"),
    CodecUnsupported("codec-unsupported"),
    AuthFailed("auth-failed"),
    Busy("busy"),
    Internal("internal");

    companion object {
        fun fromWire(s: String): ErrorCode = entries.firstOrNull { it.wire == s }
            ?: throw IllegalArgumentException("unknown error code $s")
    }
}

enum class Compat { Full, Degraded, Incompatible }

fun compat(ours: Pair<Int, Int>, theirs: Pair<Int, Int>): Compat = when {
    ours.first != theirs.first -> Compat.Incompatible
    ours.second != theirs.second -> Compat.Degraded
    else -> Compat.Full
}

fun negotiateCodec(publisherCaps: List<String>, viewerCaps: List<String>): VideoCodec? {
    for (c in listOf(VideoCodec.Hevc, VideoCodec.H264)) {
        if (publisherCaps.contains(c.wire) && viewerCaps.contains(c.wire)) return c
    }
    return null
}

fun supportsEncryption(publisherCaps: List<String>, viewerCaps: List<String>): Boolean =
    publisherCaps.contains(Zapcast.CAP_ENCRYPTION) && viewerCaps.contains(Zapcast.CAP_ENCRYPTION)

fun supportsCursorOverlay(publisherCaps: List<String>, viewerCaps: List<String>): Boolean =
    publisherCaps.contains(Zapcast.CAP_CURSOR_OVERLAY) && viewerCaps.contains(Zapcast.CAP_CURSOR_OVERLAY)

fun mediaEncryptionEnabled(
    paired: Boolean,
    localMinor: Int,
    peerMinor: Int,
    publisherCaps: List<String>,
    viewerCaps: List<String>,
): Boolean {
    return if (paired && localMinor >= Zapcast.ENCRYPTION_PROTO_MINOR && peerMinor >= Zapcast.ENCRYPTION_PROTO_MINOR) {
        true
    } else {
        supportsEncryption(publisherCaps, viewerCaps)
    }
}

fun authenticatedPeerMinor(handshakeMinor: Int, confirmedMinor: Int?): Int =
    confirmedMinor ?: handshakeMinor

sealed class Message {
    abstract val type: String
    abstract fun toJson(): JsonValue.Obj

    data class Hello(
        val protoMajor: Int,
        val protoMinor: Int,
        val deviceId: String,
        val name: String,
        val caps: List<String>,
    ) : Message() {
        override val type = "hello"
        override fun toJson() = Json.obj(
            "type" to Json.str(type),
            "proto_major" to Json.num(protoMajor),
            "proto_minor" to Json.num(protoMinor),
            "device_id" to Json.str(deviceId),
            "name" to Json.str(name),
            "caps" to Json.arrStr(caps),
        )
    }

    data class Welcome(
        val protoMajor: Int,
        val protoMinor: Int,
        val name: String,
        val caps: List<String>,
        val pairNonce: String?,
        val authNonce: String?,
    ) : Message() {
        override val type = "welcome"
        override fun toJson() = Json.obj(
            "type" to Json.str(type),
            "proto_major" to Json.num(protoMajor),
            "proto_minor" to Json.num(protoMinor),
            "name" to Json.str(name),
            "caps" to Json.arrStr(caps),
            "pair_nonce" to (pairNonce?.let { Json.str(it) } ?: Json.NULL),
            "auth_nonce" to (authNonce?.let { Json.str(it) } ?: Json.NULL),
        )
    }

    data class Pair(val nonce: String, val proof: String) : Message() {
        override val type = "pair"
        override fun toJson() = Json.obj(
            "type" to Json.str(type),
            "nonce" to Json.str(nonce),
            "proof" to Json.str(proof),
        )
    }

    data class PairResult(val ok: Boolean) : Message() {
        override val type = "pair-result"
        override fun toJson() = Json.obj("type" to Json.str(type), "ok" to Json.bool(ok))
    }

    data class Start(
        val codec: VideoCodec,
        val width: Int,
        val height: Int,
        val fps: Int,
        val bitrateKbps: Int,
        val audio: Boolean,
        val sourceLabel: String,
        val protoMinor: Int?,
    ) : Message() {
        override val type = "start"
        override fun toJson(): JsonValue.Obj {
            val fields = linkedMapOf<String, JsonValue>(
                "type" to Json.str(type),
                "codec" to Json.str(codec.wire),
                "width" to Json.num(width),
                "height" to Json.num(height),
                "fps" to Json.num(fps),
                "bitrate_kbps" to Json.num(bitrateKbps),
                "audio" to Json.bool(audio),
                "source_label" to Json.str(sourceLabel),
            )
            if (protoMinor != null) fields["proto_minor"] = Json.num(protoMinor)
            return JsonValue.Obj(fields)
        }
    }

    data class StartOk(
        val udpPort: Int,
        val sessionId: Long,
        val encPubkey: String?,
        val protoMinor: Int?,
    ) : Message() {
        override val type = "start-ok"
        override fun toJson(): JsonValue.Obj {
            val fields = linkedMapOf<String, JsonValue>(
                "type" to Json.str(type),
                "udp_port" to Json.num(udpPort),
                "session_id" to Json.num(sessionId),
            )
            if (encPubkey != null) fields["enc_pubkey"] = Json.str(encPubkey)
            if (protoMinor != null) fields["proto_minor"] = Json.num(protoMinor)
            return JsonValue.Obj(fields)
        }
    }

    data class EncryptionReady(val pubkey: String) : Message() {
        override val type = "encryption-ready"
        override fun toJson() = Json.obj("type" to Json.str(type), "pubkey" to Json.str(pubkey))
    }

    data class Rejected(val reason: String) : Message() {
        override val type = "rejected"
        override fun toJson() = Json.obj("type" to Json.str(type), "reason" to Json.str(reason))
    }

    data class Reconfigure(val codec: VideoCodec, val width: Int, val height: Int, val fps: Int) : Message() {
        override val type = "reconfigure"
        override fun toJson() = Json.obj(
            "type" to Json.str(type),
            "codec" to Json.str(codec.wire),
            "width" to Json.num(width),
            "height" to Json.num(height),
            "fps" to Json.num(fps),
        )
    }

    data object Stop : Message() {
        override val type = "stop"
        override fun toJson() = Json.obj("type" to Json.str(type))
    }

    data class Preempted(val by: String) : Message() {
        override val type = "preempted"
        override fun toJson() = Json.obj("type" to Json.str(type), "by" to Json.str(by))
    }

    data object SourceEnded : Message() {
        override val type = "source-ended"
        override fun toJson() = Json.obj("type" to Json.str(type))
    }

    data object KeyframeRequest : Message() {
        override val type = "keyframe-request"
        override fun toJson() = Json.obj("type" to Json.str(type))
    }

    data class Ping(val t1: Long) : Message() {
        override val type = "ping"
        override fun toJson() = Json.obj("type" to Json.str(type), "t1" to Json.num(t1))
    }

    data class Pong(val t1: Long, val t2: Long, val t3: Long) : Message() {
        override val type = "pong"
        override fun toJson() = Json.obj(
            "type" to Json.str(type),
            "t1" to Json.num(t1),
            "t2" to Json.num(t2),
            "t3" to Json.num(t3),
        )
    }

    data class Stats(val lossPct: Float, val recvKbps: Int, val fps: Float) : Message() {
        override val type = "stats"
        override fun toJson() = Json.obj(
            "type" to Json.str(type),
            "loss_pct" to Json.num(lossPct),
            "recv_kbps" to Json.num(recvKbps),
            "fps" to Json.num(fps),
        )
    }

    data class Error(val code: ErrorCode, val message: String) : Message() {
        override val type = "error"
        override fun toJson() = Json.obj(
            "type" to Json.str(type),
            "code" to Json.str(code.wire),
            "message" to Json.str(message),
        )
    }

    fun macInput(): ByteArray = Json.stringify(toJson()).toByteArray(Charsets.UTF_8)

    companion object {
        fun fromJson(obj: JsonValue.Obj): Message {
            val type = obj.str("type") ?: throw IllegalArgumentException("missing type")
            fun i(k: String) = obj.num(k)?.toInt() ?: throw IllegalArgumentException("missing $k")
            fun l(k: String) = obj.num(k)?.toLong() ?: throw IllegalArgumentException("missing $k")
            fun s(k: String) = obj.str(k) ?: throw IllegalArgumentException("missing $k")
            fun caps() = obj.arr("caps")?.map { (it as JsonValue.Str).value } ?: emptyList()
            return when (type) {
                "hello" -> Hello(i("proto_major"), i("proto_minor"), s("device_id"), s("name"), caps())
                "welcome" -> Welcome(
                    i("proto_major"), i("proto_minor"), s("name"), caps(),
                    obj.optStr("pair_nonce"), obj.optStr("auth_nonce"),
                )
                "pair" -> Pair(s("nonce"), s("proof"))
                "pair-result" -> PairResult(obj.bool("ok") ?: false)
                "start" -> Start(
                    VideoCodec.fromWire(s("codec")), i("width"), i("height"), i("fps"),
                    i("bitrate_kbps"), obj.bool("audio") ?: false, s("source_label"),
                    obj.optNum("proto_minor")?.toInt(),
                )
                "start-ok" -> StartOk(
                    i("udp_port"),
                    obj.num("session_id")?.toLong() ?: 0L,
                    obj.optStr("enc_pubkey"),
                    obj.optNum("proto_minor")?.toInt(),
                )
                "encryption-ready" -> EncryptionReady(s("pubkey"))
                "rejected" -> Rejected(s("reason"))
                "reconfigure" -> Reconfigure(VideoCodec.fromWire(s("codec")), i("width"), i("height"), i("fps"))
                "stop" -> Stop
                "preempted" -> Preempted(s("by"))
                "source-ended" -> SourceEnded
                "keyframe-request" -> KeyframeRequest
                "ping" -> Ping(l("t1"))
                "pong" -> Pong(l("t1"), l("t2"), l("t3"))
                "stats" -> Stats(
                    (obj.num("loss_pct") ?: 0).toFloat(),
                    i("recv_kbps"),
                    (obj.num("fps") ?: 0).toFloat(),
                )
                "error" -> Error(ErrorCode.fromWire(s("code")), s("message"))
                else -> throw IllegalArgumentException("unknown type $type")
            }
        }
    }
}

data class Envelope(val msg: Message, val mac: String? = null) {
    fun toLine(): String {
        val fields = linkedMapOf<String, JsonValue>("msg" to msg.toJson())
        if (mac != null) fields["mac"] = Json.str(mac)
        return Json.stringify(JsonValue.Obj(fields)) + "\n"
    }

    companion object {
        fun plain(msg: Message) = Envelope(msg, null)

        fun fromLine(line: String): Envelope {
            val v = Json.parse(line.trimEnd()) as? JsonValue.Obj
                ?: throw IllegalArgumentException("envelope must be object")
            val msgObj = v.fields["msg"] as? JsonValue.Obj
                ?: throw IllegalArgumentException("missing msg")
            return Envelope(Message.fromJson(msgObj), v.optStr("mac"))
        }
    }
}
