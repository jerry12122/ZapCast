package com.zapcast.protocol

/** Shared constants aligned with `zapcast-core` and `zapcast-net`. */
object Zapcast {
    const val SERVICE_TYPE = "_zapcast._tcp."
    const val SERVICE_TYPE_LOCAL = "_zapcast._tcp.local."
    const val DEFAULT_SIGNAL_PORT = 47800
    const val PROTO_MAJOR = 1
    const val PROTO_MINOR = 1
    const val ENCRYPTION_PROTO_MINOR = 1
    const val CAP_ENCRYPTION = "enc-v1"
    const val CAP_CURSOR_OVERLAY = "cursor-overlay"

    fun localCaps(hevc: Boolean = true, h264: Boolean = true, cursorOverlay: Boolean = true): List<String> {
        val caps = ArrayList<String>(5)
        if (hevc) caps += "hevc"
        if (h264) caps += "h264"
        caps += "opus"
        caps += CAP_ENCRYPTION
        if (cursorOverlay) caps += CAP_CURSOR_OVERLAY
        return caps
    }
}
