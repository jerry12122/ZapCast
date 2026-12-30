package com.zapcast.android.sender

import android.app.Notification
import android.app.PendingIntent
import android.app.Service
import android.content.Intent
import android.content.pm.ServiceInfo
import android.media.projection.MediaProjection
import android.media.projection.MediaProjectionManager
import android.os.Build
import android.os.IBinder
import android.util.DisplayMetrics
import android.view.WindowManager
import androidx.core.app.NotificationCompat
import com.zapcast.android.MainActivity
import com.zapcast.android.Prefs
import com.zapcast.android.R
import com.zapcast.android.ZapCastApp
import com.zapcast.android.media.AudioCapture
import com.zapcast.android.media.ScreenEncoder
import com.zapcast.protocol.CastParams
import com.zapcast.protocol.PublisherEvent
import com.zapcast.protocol.PublisherIdentity
import com.zapcast.protocol.PublisherSession
import com.zapcast.protocol.StreamKind
import com.zapcast.protocol.VideoCodec
import com.zapcast.protocol.Zapcast
import com.zapcast.protocol.negotiateCodec
import com.zapcast.protocol.startKbps

class CastForegroundService : Service() {
    private var projection: MediaProjection? = null
    private var encoder: ScreenEncoder? = null
    private var audio: AudioCapture? = null
    private var session: PublisherSession? = null

    override fun onBind(intent: Intent?): IBinder? = null

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        when (intent?.action) {
            ACTION_STOP -> {
                stopCast()
                stopSelf()
                return START_NOT_STICKY
            }
            ACTION_PIN -> {
                session?.submitPin(intent.getStringExtra(EXTRA_PIN))
                return START_STICKY
            }
        }
        val resultCode = intent?.getIntExtra(EXTRA_RESULT_CODE, 0) ?: 0
        val data = intent?.getParcelableExtra<Intent>(EXTRA_DATA)
        val host = intent?.getStringExtra(EXTRA_HOST) ?: return START_NOT_STICKY
        val port = intent.getIntExtra(EXTRA_PORT, 47800)
        val viewerId = intent.getStringExtra(EXTRA_VIEWER_ID) ?: host
        val viewerName = intent.getStringExtra(EXTRA_VIEWER_NAME) ?: host
        if (data == null) return START_NOT_STICKY

        val notification = notification()
        if (Build.VERSION.SDK_INT >= 29) {
            startForeground(NOTIF_ID, notification, ServiceInfo.FOREGROUND_SERVICE_TYPE_MEDIA_PROJECTION)
        } else {
            startForeground(NOTIF_ID, notification)
        }

        val mgr = getSystemService(MEDIA_PROJECTION_SERVICE) as MediaProjectionManager
        val proj = mgr.getMediaProjection(resultCode, data)
        projection = proj
        proj.registerCallback(object : MediaProjection.Callback() {
            override fun onStop() {
                stopCast()
                stopSelf()
            }
        }, null)

        val prefs = Prefs(this)
        val metrics = DisplayMetrics()
        @Suppress("DEPRECATION")
        (getSystemService(WINDOW_SERVICE) as WindowManager).defaultDisplay.getRealMetrics(metrics)

        val identity = PublisherIdentity(prefs.deviceId, prefs.deviceName, Zapcast.localCaps(cursorOverlay = false))
        val sess = PublisherSession(
            identity, host, port, viewerId, viewerName, prefs.trustStore(),
        ) { ev ->
            CastBus.emit(ev)
            when (ev) {
                is PublisherEvent.Casting -> encoder?.requestKeyFrame()
                is PublisherEvent.KeyframeRequest -> encoder?.requestKeyFrame()
                is PublisherEvent.Stats -> {
                    if (ev.lossPct > 2f) encoder?.setBitrate((prefs.maxHeight.let { startKbps(1280, it, prefs.fps) } / 2).coerceAtLeast(2000))
                }
                is PublisherEvent.Paired -> {
                    val store = prefs.trustStore()
                    store.insert(ev.viewerId, ev.viewerName, ev.key)
                    prefs.saveTrust(store)
                }
                is PublisherEvent.Ended -> {
                    stopCast()
                    stopSelf()
                }
                else -> {}
            }
        }
        session = sess
        Thread({
            sess.run { viewerCaps ->
                val codec = negotiateCodec(
                    Zapcast.localCaps(hevc = prefs.preferHevc, cursorOverlay = false),
                    viewerCaps,
                ) ?: VideoCodec.H264
                val enc = ScreenEncoder(
                    proj, metrics, codec, prefs.fps, startKbps(metrics.widthPixels, metrics.heightPixels, prefs.fps),
                    prefs.maxHeight,
                ) { data, key, pts ->
                    try { sess.sender?.send(StreamKind.Video, pts, key, data) } catch (_: Exception) {}
                }
                encoder = enc
                enc.start()
                if (prefs.shareAudio && Build.VERSION.SDK_INT >= 29) {
                    val cap = AudioCapture(proj) { data, pts ->
                        try { sess.sender?.send(StreamKind.Audio, pts, false, data) } catch (_: Exception) {}
                    }
                    audio = cap
                    cap.start()
                }
                CastParams(codec, enc.width, enc.height, prefs.fps, startKbps(enc.width, enc.height, prefs.fps), prefs.shareAudio, "screen")
            }
        }, "zapcast-publisher").start()
        return START_STICKY
    }

    private fun stopCast() {
        session?.stop()
        session = null
        audio?.stop(); audio = null
        encoder?.stop(); encoder = null
        try { projection?.stop() } catch (_: Exception) {}
        projection = null
    }

    override fun onDestroy() {
        stopCast()
        super.onDestroy()
    }

    private fun notification(): Notification {
        val pi = PendingIntent.getActivity(this, 0, Intent(this, MainActivity::class.java), PendingIntent.FLAG_IMMUTABLE)
        return NotificationCompat.Builder(this, ZapCastApp.CHANNEL_CAST)
            .setContentTitle(getString(R.string.app_name))
            .setContentText(getString(R.string.notification_cast))
            .setSmallIcon(R.drawable.ic_launcher)
            .setContentIntent(pi)
            .setOngoing(true)
            .build()
    }

    companion object {
        const val ACTION_STOP = "stop"
        const val ACTION_PIN = "pin"
        const val EXTRA_RESULT_CODE = "result"
        const val EXTRA_DATA = "data"
        const val EXTRA_HOST = "host"
        const val EXTRA_PORT = "port"
        const val EXTRA_VIEWER_ID = "vid"
        const val EXTRA_VIEWER_NAME = "vname"
        const val EXTRA_PIN = "pin"
        const val NOTIF_ID = 41
    }
}

object CastBus {
    @Volatile var listener: ((PublisherEvent) -> Unit)? = null
    fun emit(ev: PublisherEvent) { listener?.invoke(ev) }
}
