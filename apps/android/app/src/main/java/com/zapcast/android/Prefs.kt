package com.zapcast.android

import android.content.Context
import android.os.Build
import com.zapcast.android.media.VideoDecoder
import com.zapcast.protocol.PinMode
import com.zapcast.protocol.TrustStore
import java.util.UUID

class Prefs(ctx: Context) {
    private val sp = ctx.getSharedPreferences("zapcast", Context.MODE_PRIVATE)

    var deviceId: String
        get() {
            val existing = sp.getString("device_id", null)
            if (existing != null) return existing
            val id = UUID.randomUUID().toString().replace("-", "").take(16)
            sp.edit().putString("device_id", id).apply()
            return id
        }
        set(value) { sp.edit().putString("device_id", value).apply() }

    var deviceName: String
        get() = sp.getString("device_name", null) ?: defaultName()
        set(value) { sp.edit().putString("device_name", value).apply() }

    var pinMode: PinMode
        get() = PinMode.entries.getOrElse(sp.getInt("pin_mode", 0)) { PinMode.Off }
        set(value) { sp.edit().putInt("pin_mode", value.ordinal).apply() }

    var fixedPin: String
        get() = sp.getString("fixed_pin", "1234") ?: "1234"
        set(value) { sp.edit().putString("fixed_pin", value).apply() }

    var confirmRequired: Boolean
        get() = sp.getBoolean("confirm", false)
        set(value) { sp.edit().putBoolean("confirm", value).apply() }

    /** Show a QR code that lets a phone or browser cast without the app. */
    var webReceive: Boolean
        get() = sp.getBoolean("web_receive", true)
        set(value) { sp.edit().putBoolean("web_receive", value).apply() }

    /** Finding the bars reads the picture back, which TV chips are not made for: opt in there. */
    var hideBlackBars: Boolean
        get() = sp.getBoolean("hide_black_bars", !VideoDecoder.onAmlogic)
        set(value) { sp.edit().putBoolean("hide_black_bars", value).apply() }

    /** Set while reading the picture back for the first time; still set after a start, it crashed the app. */
    var readingBack: Boolean
        get() = sp.getBoolean("reading_back", false)
        set(value) { sp.edit().putBoolean("reading_back", value).commit() }

    var fps: Int
        get() = sp.getInt("fps", 30)
        set(value) { sp.edit().putInt("fps", value).apply() }

    var maxHeight: Int
        get() = sp.getInt("max_height", 1080)
        set(value) { sp.edit().putInt("max_height", value).apply() }

    var shareAudio: Boolean
        get() = sp.getBoolean("share_audio", true)
        set(value) { sp.edit().putBoolean("share_audio", value).apply() }

    var preferHevc: Boolean
        get() = sp.getBoolean("prefer_hevc", true)
        set(value) { sp.edit().putBoolean("prefer_hevc", value).apply() }

    fun trustStore(): TrustStore = TrustStore.fromJson(sp.getString("trust", "") ?: "")

    fun saveTrust(store: TrustStore) {
        sp.edit().putString("trust", store.toJson()).apply()
    }

    private fun defaultName(): String {
        val model = Build.MODEL ?: "Android"
        return "$model ZapCast"
    }
}
