package com.zapcast.protocol

data class Advert(
    val deviceId: String,
    val name: String,
    val port: Int,
    val caps: List<String>,
    val busyBy: String?,
    val pinRequired: Boolean,
    val airplay: Boolean,
) {
    fun txt(): List<Pair<String, String>> {
        val v = mutableListOf(
            "name" to name,
            "id" to deviceId,
            "proto" to Zapcast.PROTO_MAJOR.toString(),
            "caps" to caps.joinToString(","),
            "state" to if (busyBy != null) "busy" else "idle",
            "pin" to if (pinRequired) "1" else "0",
            "airplay" to if (airplay) "1" else "0",
        )
        if (busyBy != null) v += "busy_by" to busyBy
        return v
    }

    companion object {
        fun parseTxt(get: (String) -> String?, port: Int): Pair<Advert, Int> {
            val caps = get("caps")?.split(',')?.filter { it.isNotEmpty() } ?: emptyList()
            val ad = Advert(
                deviceId = get("id") ?: "",
                name = get("name") ?: "?",
                port = port,
                caps = caps,
                busyBy = if (get("state") == "busy") get("busy_by") ?: "" else null,
                pinRequired = get("pin") == "1",
                airplay = get("airplay") == "1",
            )
            val proto = get("proto")?.toIntOrNull() ?: 0
            return ad to proto
        }
    }
}

data class FoundViewer(
    val fullname: String,
    val advert: Advert,
    val addrs: List<String>,
    val protoMajor: Int,
)
