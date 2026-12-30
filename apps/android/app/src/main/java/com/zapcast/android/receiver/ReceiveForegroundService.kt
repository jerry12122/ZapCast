package com.zapcast.android.receiver

import android.app.Notification
import android.app.PendingIntent
import android.app.Service
import android.content.Intent
import android.content.pm.ServiceInfo
import android.net.wifi.WifiManager
import android.os.Build
import android.os.IBinder
import android.util.Log
import androidx.core.app.NotificationCompat
import com.zapcast.android.MainActivity
import com.zapcast.android.Prefs
import com.zapcast.android.R
import com.zapcast.android.ZapCastApp
import com.zapcast.android.media.VideoDecoder
import com.zapcast.protocol.Advert
import com.zapcast.protocol.CursorUpdate
import com.zapcast.protocol.Frame
import com.zapcast.protocol.IncomingStart
import com.zapcast.protocol.PinMode
import com.zapcast.protocol.VideoCodec
import com.zapcast.protocol.ViewerCallbacks
import com.zapcast.protocol.ViewerIdentity
import com.zapcast.protocol.ViewerServer
import com.zapcast.protocol.Zapcast
import com.zapcast.android.discovery.NsdHelper
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit

class ReceiveForegroundService : Service() {
    private var server: ViewerServer? = null
    private var web: WebReceiver? = null
    private var nsd: NsdHelper? = null
    // Wi-Fi power saving holds packets back for up to 100 ms or more, which shows as stutter.
    // Not every TV knows the low-latency kind, so hold the older one as well.
    private val wifiLocks by lazy {
        @Suppress("DEPRECATION")
        val modes = listOfNotNull(WifiManager.WIFI_MODE_FULL_HIGH_PERF, if (Build.VERSION.SDK_INT >= 29) WifiManager.WIFI_MODE_FULL_LOW_LATENCY else null)
        val wifi = applicationContext.getSystemService(WIFI_SERVICE) as WifiManager
        modes.map { m -> wifi.createWifiLock(m, "zapcast-cast-$m").apply { setReferenceCounted(false) } }
    }

    override fun onBind(intent: Intent?): IBinder? = null

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        if (intent?.action == ACTION_STOP) {
            shutdown()
            stopSelf()
            return START_NOT_STICKY
        }
        if (intent?.action == ACTION_END_CAST) {
            server?.endCast()
            return START_STICKY
        }
        if (intent?.action == ACTION_RESTART) shutdown()
        val notification = notification()
        if (Build.VERSION.SDK_INT >= 29) {
            startForeground(NOTIF_ID, notification, ServiceInfo.FOREGROUND_SERVICE_TYPE_MEDIA_PLAYBACK)
        } else startForeground(NOTIF_ID, notification)

        if (server != null) return START_STICKY
        val prefs = Prefs(this)
        val identity = ViewerIdentity(
            prefs.deviceId,
            prefs.deviceName,
            receiveCaps(),
            prefs.pinMode,
            prefs.fixedPin,
            prefs.trustStore(),
            prefs.confirmRequired,
        )
        val callbacks = object : ViewerCallbacks {
            override fun onStandby(pin: String?) { ReceiveBus.standby(pin) }
            override fun onNeedConfirm(name: String): Boolean {
                if (!prefs.confirmRequired) return true
                val latch = CountDownLatch(1)
                var accepted = false
                ReceiveBus.askConfirm(name) { ok ->
                    accepted = ok
                    latch.countDown()
                }
                latch.await(60, TimeUnit.SECONDS)
                return accepted
            }
            override fun onCasting(info: IncomingStart) {
                wifiLocks.forEach { it.acquire() }
                ReceiveBus.casting(info)
            }
            override fun onVideo(frame: Frame, codec: VideoCodec): Boolean = ReceiveBus.video(frame, codec)
            override fun onAudio(frame: Frame) { ReceiveBus.audio(frame) }
            override fun onCursor(update: CursorUpdate) { ReceiveBus.onCursor?.invoke(update) }
            override fun onStats(lossPct: Float, kbps: Int, fps: Float) { ReceiveBus.stats(lossPct, kbps, fps) }
            override fun onEnded() {
                releaseWifi()
                ReceiveBus.ended()
            }
            override fun onLog(message: String) { Log.i("ZapCast", message) }
            override fun onBusyBy(name: String?) {
                ReceiveBus.busyBy = name
                publish()
            }
            override fun currentPin(): String? = when (prefs.pinMode) {
                PinMode.Off -> null
                PinMode.Fixed -> prefs.fixedPin
                PinMode.Random -> server?.pairingPin
            }
            override fun onPaired(deviceId: String, name: String, key: ByteArray) {
                val store = prefs.trustStore()
                store.insert(deviceId, name, key)
                prefs.saveTrust(store)
            }
        }
        val srv = ViewerServer(identity, callbacks)
        server = srv
        ReceiveBus.port = srv.port
        srv.start()
        if (prefs.webReceive && WebNative.available) {
            // The fixed PIN is the browser's code too, so there is only one number to know.
            val code = if (prefs.pinMode == PinMode.Fixed) prefs.fixedPin.ifEmpty { null } else null
            web = WebReceiver(applicationContext, srv, callbacks, prefs.deviceName, code).also { it.start() }
        }
        nsd = NsdHelper(this)
        publish()
        ReceiveBus.standby(callbacks.currentPin())
        return START_STICKY
    }

    private fun receiveCaps() = Zapcast.localCaps(hevc = VideoDecoder.hasHevc)

    private fun publish() {
        val prefs = Prefs(this)
        val srv = server ?: return
        nsd?.publish(
            Advert(
                prefs.deviceId,
                prefs.deviceName,
                srv.port,
                receiveCaps(),
                ReceiveBus.busyBy,
                prefs.pinMode != PinMode.Off,
                false,
            ),
        )
    }

    private fun shutdown() {
        nsd?.unpublish()
        web?.stop()
        web = null
        server?.stop()
        server = null
        releaseWifi()
    }

    private fun releaseWifi() = wifiLocks.forEach { if (it.isHeld) it.release() }

    override fun onDestroy() {
        shutdown()
        super.onDestroy()
    }

    private fun notification(): Notification {
        val pi = PendingIntent.getActivity(this, 0, Intent(this, MainActivity::class.java), PendingIntent.FLAG_IMMUTABLE)
        return NotificationCompat.Builder(this, ZapCastApp.CHANNEL_RECV)
            .setContentTitle(getString(R.string.app_name))
            .setContentText(getString(R.string.notification_receive))
            .setSmallIcon(R.drawable.ic_launcher)
            .setContentIntent(pi)
            .setOngoing(true)
            .build()
    }

    companion object {
        const val ACTION_STOP = "stop"
        const val ACTION_END_CAST = "end-cast"
        const val ACTION_RESTART = "restart"
        const val NOTIF_ID = 42
    }
}

object ReceiveBus {
    @Volatile var port: Int = 47800
    @Volatile var busyBy: String? = null
    @Volatile var onStandby: ((String?) -> Unit)? = null
    @Volatile var onCasting: ((IncomingStart) -> Unit)? = null
    @Volatile var onVideo: ((Frame, VideoCodec) -> Boolean)? = null
    @Volatile var onAudio: ((Frame) -> Unit)? = null
    @Volatile var onCursor: ((CursorUpdate) -> Unit)? = null
    @Volatile var onStats: ((Float, Int, Float) -> Unit)? = null
    @Volatile var onEnded: (() -> Unit)? = null
    /** The cast on screen, for a screen that opens while one is already running. */
    @Volatile var current: IncomingStart? = null
    @Volatile var confirmHandler: ((String, (Boolean) -> Unit) -> Unit)? = null

    fun standby(pin: String?) { onStandby?.invoke(pin) }
    fun casting(info: IncomingStart) { current = info; onCasting?.invoke(info) }
    fun video(frame: Frame, codec: VideoCodec): Boolean = onVideo?.invoke(frame, codec) ?: false
    fun audio(frame: Frame) { onAudio?.invoke(frame) }
    fun stats(lossPct: Float, kbps: Int, fps: Float) { onStats?.invoke(lossPct, kbps, fps) }
    fun ended() { current = null; onEnded?.invoke() }
    fun askConfirm(name: String, cb: (Boolean) -> Unit) {
        val h = confirmHandler
        if (h == null) cb(false) else h(name, cb)
    }
}
