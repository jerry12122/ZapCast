package com.zapcast.android

import android.Manifest
import android.app.Activity
import android.app.ActivityManager
import android.content.Intent
import android.content.pm.PackageManager
import android.graphics.Bitmap
import android.graphics.Color as AndroidColor
import android.media.projection.MediaProjectionManager
import android.os.Build
import android.os.Bundle
import android.os.Handler
import android.os.Looper
import android.os.SystemClock
import android.util.Log
import android.view.KeyEvent
import android.view.PixelCopy
import android.view.SurfaceHolder
import android.view.SurfaceView
import android.view.View
import android.view.WindowManager
import androidx.activity.ComponentActivity
import androidx.activity.compose.BackHandler
import androidx.activity.compose.setContent
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.tween
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.focusable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.requiredSize
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.selection.toggleable
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Button
import androidx.compose.material3.FilterChip
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Switch
import androidx.compose.material3.Text
import androidx.compose.material3.darkColorScheme
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateListOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clipToBounds
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.focus.onFocusChanged
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.FilterQuality
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.graphics.drawscope.scale
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.compose.ui.viewinterop.AndroidView
import androidx.core.content.ContextCompat
import androidx.core.view.WindowCompat
import androidx.core.view.WindowInsetsCompat
import androidx.core.view.WindowInsetsControllerCompat
import com.zapcast.android.discovery.NsdHelper
import com.zapcast.android.media.Playback
import com.zapcast.android.receiver.ReceiveBus
import com.zapcast.android.receiver.ReceiveForegroundService
import com.zapcast.android.receiver.WebNative
import com.zapcast.android.sender.CastBus
import com.zapcast.android.sender.CastForegroundService
import com.zapcast.protocol.Bars
import com.zapcast.protocol.BlackBars
import com.zapcast.protocol.CursorShape
import com.zapcast.protocol.FoundViewer
import com.zapcast.protocol.IncomingStart
import com.zapcast.protocol.PinMode
import com.zapcast.protocol.PublisherEvent
import com.zapcast.protocol.Zapcast
import java.nio.ByteBuffer
import java.nio.ByteOrder
import kotlin.coroutines.resume
import kotlin.math.abs
import kotlin.math.max
import kotlin.math.min
import kotlin.math.sqrt
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.delay
import kotlinx.coroutines.suspendCancellableCoroutine
import kotlinx.coroutines.withContext

class MainActivity : ComponentActivity() {
    private lateinit var prefs: Prefs
    private var nsd: NsdHelper? = null
    private var multicast: android.net.wifi.WifiManager.MulticastLock? = null
    private val isTv by lazy { packageManager.hasSystemFeature(PackageManager.FEATURE_LEANBACK) }

    private var pendingHost = ""
    private var pendingPort = Zapcast.DEFAULT_SIGNAL_PORT
    private var pendingViewerId = ""
    var pendingViewerName = ""
        private set

    private val projectionLauncher = registerForActivityResult(ActivityResultContracts.StartActivityForResult()) { res ->
        if (res.resultCode == Activity.RESULT_OK && res.data != null) {
            val i = Intent(this, CastForegroundService::class.java).apply {
                putExtra(CastForegroundService.EXTRA_RESULT_CODE, res.resultCode)
                putExtra(CastForegroundService.EXTRA_DATA, res.data)
                putExtra(CastForegroundService.EXTRA_HOST, pendingHost)
                putExtra(CastForegroundService.EXTRA_PORT, pendingPort)
                putExtra(CastForegroundService.EXTRA_VIEWER_ID, pendingViewerId)
                putExtra(CastForegroundService.EXTRA_VIEWER_NAME, pendingViewerName)
            }
            ContextCompat.startForegroundService(this, i)
        }
    }

    private val permissionLauncher = registerForActivityResult(ActivityResultContracts.RequestMultiplePermissions()) { }

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        prefs = Prefs(this)
        if (prefs.readingBack) {
            Log.w("ZapCast", "the app went down while reading the picture back: black bars stay from now on")
            prefs.hideBlackBars = false
            prefs.readingBack = false
        }
        hideBars = prefs.hideBlackBars
        logLastExit()
        multicast = NetUtil.acquireMulticastLock(this)
        requestNeededPermissions()
        if (isTv) {
            window.addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)
            enterImmersive()
        }
        setContent {
            MaterialTheme(colorScheme = darkColorScheme(primary = Color(0xFF5B67D8), onPrimary = Color.White, background = Color(0xFF0E1116))) {
                ZapCastRoot(isTv = isTv, prefs = prefs, activity = this)
            }
        }
    }

    /** A crash in a driver leaves nothing in our own log; Android remembers it.
     *  Several, as the receiving service starts again by itself in between. */
    private fun logLastExit() {
        if (Build.VERSION.SDK_INT < 30) return
        val exits = getSystemService(ActivityManager::class.java).getHistoricalProcessExitReasons(null, 0, 3)
        for (e in exits) Log.i("ZapCast", "earlier exit: $e")
    }

    override fun onDestroy() {
        nsd?.stopBrowse()
        multicast?.release()
        // With no screen to show it on, a cast must not be accepted.
        if (isFinishing) stopService(Intent(this, ReceiveForegroundService::class.java))
        super.onDestroy()
    }

    fun startReceive() {
        ContextCompat.startForegroundService(this, Intent(this, ReceiveForegroundService::class.java))
    }

    fun stopReceive() {
        startService(Intent(this, ReceiveForegroundService::class.java).setAction(ReceiveForegroundService.ACTION_STOP))
    }

    fun restartReceive() {
        ContextCompat.startForegroundService(this, Intent(this, ReceiveForegroundService::class.java).setAction(ReceiveForegroundService.ACTION_RESTART))
    }

    fun endIncomingCast() {
        startService(Intent(this, ReceiveForegroundService::class.java).setAction(ReceiveForegroundService.ACTION_END_CAST))
    }

    fun requestCast(host: String, port: Int, viewerId: String, viewerName: String) {
        pendingHost = host
        pendingPort = port
        pendingViewerId = viewerId
        pendingViewerName = viewerName
        val mgr = getSystemService(MEDIA_PROJECTION_SERVICE) as MediaProjectionManager
        projectionLauncher.launch(mgr.createScreenCaptureIntent())
    }

    fun submitPin(pin: String) {
        startService(Intent(this, CastForegroundService::class.java).setAction(CastForegroundService.ACTION_PIN).putExtra(CastForegroundService.EXTRA_PIN, pin))
    }

    fun stopCast() {
        startService(Intent(this, CastForegroundService::class.java).setAction(CastForegroundService.ACTION_STOP))
    }

    fun browse(onUpdate: (List<FoundViewer>) -> Unit) {
        val helper = nsd ?: NsdHelper(this).also { nsd = it }
        helper.onChange = { runOnUiThread { onUpdate(helper.snapshot()) } }
        helper.startBrowse(prefs.deviceId)
        onUpdate(helper.snapshot())
    }

    private fun requestNeededPermissions() {
        // A TV only receives: it records nothing and has no notification shade.
        if (isTv) return
        val need = mutableListOf<String>()
        if (prefs.shareAudio && ContextCompat.checkSelfPermission(this, Manifest.permission.RECORD_AUDIO) != PackageManager.PERMISSION_GRANTED) {
            need += Manifest.permission.RECORD_AUDIO
        }
        if (Build.VERSION.SDK_INT >= 33 && ContextCompat.checkSelfPermission(this, Manifest.permission.POST_NOTIFICATIONS) != PackageManager.PERMISSION_GRANTED) {
            need += Manifest.permission.POST_NOTIFICATIONS
        }
        if (need.isNotEmpty()) permissionLauncher.launch(need.toTypedArray())
    }

    fun enterImmersive() {
        WindowCompat.setDecorFitsSystemWindows(window, false)
        WindowInsetsControllerCompat(window, window.decorView).let {
            it.hide(WindowInsetsCompat.Type.systemBars())
            it.systemBarsBehavior = WindowInsetsControllerCompat.BEHAVIOR_SHOW_TRANSIENT_BARS_BY_SWIPE
        }
    }

    fun readingBack(on: Boolean) {
        if (prefs.readingBack != on) prefs.readingBack = on
    }

    /** OK / Info on the remote, while a cast is showing. */
    var showStats by mutableStateOf(false)
        private set

    /**
     * Whether the picture comes from a phone, or a browser on one. A computer's is never sideways,
     * and tells itself apart by sending its pointer separately.
     */
    var fromPhone by mutableStateOf(true)
    /** Quarter turns to the right. A phone browser always sends its screen upright. */
    var turns by mutableStateOf(0)
    var hideBars by mutableStateOf(true)
        private set

    override fun onKeyDown(keyCode: Int, event: KeyEvent): Boolean {
        if (ReceiveBus.current == null) return super.onKeyDown(keyCode, event)
        val left = keyCode == KeyEvent.KEYCODE_DPAD_LEFT
        val up = keyCode == KeyEvent.KEYCODE_DPAD_UP
        when {
            keyCode in STATS_KEYS -> showStats = !showStats
            fromPhone && (left || keyCode == KeyEvent.KEYCODE_DPAD_RIGHT) -> turns = (turns + if (left) 3 else 1) % 4
            fromPhone && (up || keyCode == KeyEvent.KEYCODE_DPAD_DOWN) -> {
                hideBars = !hideBars
                prefs.hideBlackBars = hideBars
            }
            else -> return super.onKeyDown(keyCode, event)
        }
        return true
    }

    private companion object {
        val STATS_KEYS = setOf(KeyEvent.KEYCODE_DPAD_CENTER, KeyEvent.KEYCODE_ENTER, KeyEvent.KEYCODE_INFO)
    }
}

private enum class Role { Send, Receive }

@Composable
private fun ZapCastRoot(isTv: Boolean, prefs: Prefs, activity: MainActivity) {
    var role by remember { mutableStateOf(if (isTv) Role.Receive else Role.Send) }
    LaunchedEffect(role) {
        if (role == Role.Receive) activity.startReceive() else activity.stopReceive()
    }
    Column(Modifier.fillMaxSize().background(Color(0xFF0E1116))) {
        if (!isTv) {
            Row(Modifier.fillMaxWidth().padding(16.dp), horizontalArrangement = Arrangement.spacedBy(12.dp)) {
                RoleChip(stringResource(R.string.role_send), role == Role.Send) { role = Role.Send }
                RoleChip(stringResource(R.string.role_receive), role == Role.Receive) { role = Role.Receive }
            }
        }
        if (role == Role.Send) SenderScreen(prefs, activity) else ReceiverScreen(isTv, prefs, activity)
    }
}

@Composable
private fun RoleChip(label: String, selected: Boolean, modifier: Modifier = Modifier, onClick: () -> Unit) {
    var focused by remember { mutableStateOf(false) }
    Box(
        modifier
            .border(if (focused) 2.dp else 0.dp, Color.White, RoundedCornerShape(20.dp))
            .background(if (selected) Color(0xFF5B67D8) else Color(0xFF1B2430), RoundedCornerShape(20.dp))
            .onFocusChanged { focused = it.isFocused }
            .clickable(onClick = onClick)
            .padding(horizontal = 18.dp, vertical = 10.dp),
    ) { Text(label, color = Color.White) }
}

@Composable
private fun SenderScreen(prefs: Prefs, activity: MainActivity) {
    val viewers = remember { mutableStateListOf<FoundViewer>() }
    var status by remember { mutableStateOf(activity.getString(R.string.status_idle)) }
    var pinNeeded by remember { mutableStateOf(false) }
    var pinWrong by remember { mutableStateOf(false) }
    var pin by remember { mutableStateOf("") }
    var manual by remember { mutableStateOf("") }
    var casting by remember { mutableStateOf(false) }
    var fps by remember { mutableStateOf(prefs.fps) }
    var height by remember { mutableStateOf(prefs.maxHeight) }
    var audio by remember { mutableStateOf(prefs.shareAudio) }
    var hevc by remember { mutableStateOf(prefs.preferHevc) }

    DisposableEffect(Unit) {
        activity.browse { list ->
            viewers.clear(); viewers.addAll(list)
        }
        CastBus.listener = { ev ->
            activity.runOnUiThread {
                when (ev) {
                    PublisherEvent.Connecting -> status = activity.getString(R.string.status_connecting)
                    is PublisherEvent.NeedPin -> { pinNeeded = true; pinWrong = ev.wrong; status = activity.getString(R.string.status_waiting_pin) }
                    PublisherEvent.WaitingAccept -> { pinNeeded = false; status = activity.getString(R.string.status_waiting_accept) }
                    is PublisherEvent.Casting -> { casting = true; status = activity.getString(R.string.status_casting, activity.pendingViewerName) }
                    is PublisherEvent.Ended -> { casting = false; pinNeeded = false; status = activity.getString(R.string.status_ended, ev.reason) }
                    else -> {}
                }
            }
        }
        onDispose { CastBus.listener = null }
    }

    Column(Modifier.fillMaxSize().padding(16.dp).verticalScroll(rememberScrollState())) {
        Text(stringResource(R.string.receivers_title), color = Color.White, fontSize = 22.sp, fontWeight = FontWeight.SemiBold)
        Spacer(Modifier.height(8.dp))
        if (viewers.isEmpty()) Text(stringResource(R.string.no_receivers), color = Color(0xFF9AA3B5))
        viewers.forEach { v ->
            val host = v.addrs.firstOrNull() ?: return@forEach
            FocusCard(onClick = {
                if (!casting) activity.requestCast(host, v.advert.port, v.advert.deviceId.ifEmpty { "$host:${v.advert.port}" }, v.advert.name)
            }) {
                Text(v.advert.name, color = Color.White, fontSize = 18.sp)
                Text("$host:${v.advert.port}", color = Color(0xFF9AA3B5), fontSize = 13.sp)
                Text(
                    if (v.advert.busyBy != null) stringResource(R.string.busy, v.advert.busyBy!!) else stringResource(R.string.idle_state),
                    color = if (v.advert.busyBy != null) Color(0xFFE0A100) else Color(0xFF3FB27F),
                    fontSize = 13.sp,
                )
            }
        }
        Spacer(Modifier.height(16.dp))
        OutlinedTextField(manual, { manual = it }, label = { Text(stringResource(R.string.manual_ip)) }, placeholder = { Text(stringResource(R.string.manual_ip_hint)) }, modifier = Modifier.fillMaxWidth())
        Spacer(Modifier.height(8.dp))
        Button(onClick = {
            val (h, p) = parseHostPort(manual)
            if (h.isNotEmpty()) activity.requestCast(h, p, "$h:$p", h)
        }, modifier = Modifier.focusable()) { Text(stringResource(R.string.connect)) }

        Spacer(Modifier.height(20.dp))
        Text(stringResource(R.string.quality), color = Color.White)
        Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            listOf(720, 1080, 1440).forEach { h ->
                FilterChip(selected = height == h, onClick = { height = h; prefs.maxHeight = h }, label = { Text("${h}p") })
            }
        }
        Text(stringResource(R.string.fps), color = Color.White)
        Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            listOf(30, 60).forEach { f ->
                FilterChip(selected = fps == f, onClick = { fps = f; prefs.fps = f }, label = { Text("$f") })
            }
        }
        Row(verticalAlignment = Alignment.CenterVertically) {
            Text(stringResource(R.string.audio), color = Color.White, modifier = Modifier.weight(1f))
            Switch(audio, { audio = it; prefs.shareAudio = it })
        }
        Row(verticalAlignment = Alignment.CenterVertically) {
            Text("HEVC", color = Color.White, modifier = Modifier.weight(1f))
            Switch(hevc, { hevc = it; prefs.preferHevc = it })
        }
        Spacer(Modifier.height(12.dp))
        Text(status, color = Color(0xFFB8C0D0))
        if (casting) {
            Spacer(Modifier.height(8.dp))
            Button(onClick = { activity.stopCast() }) { Text(stringResource(R.string.stop_cast)) }
        }
        if (pinNeeded) {
            Spacer(Modifier.height(12.dp))
            Text(stringResource(R.string.pin_title), color = Color.White)
            if (pinWrong) Text(stringResource(R.string.pin_wrong), color = Color(0xFFE57373))
            OutlinedTextField(pin, { if (it.length <= 4) pin = it.filter { ch -> ch.isDigit() } }, modifier = Modifier.fillMaxWidth())
            Button(onClick = { activity.submitPin(pin) }) { Text(stringResource(R.string.connect)) }
        }
    }
}

@Composable
private fun ReceiverScreen(isTv: Boolean, prefs: Prefs, activity: MainActivity) {
    var pin by remember { mutableStateOf<String?>(null) }
    var casting by remember { mutableStateOf(ReceiveBus.current) }
    var confirmName by remember { mutableStateOf<String?>(null) }
    var confirmCb by remember { mutableStateOf<((Boolean) -> Unit)?>(null) }
    var address by remember { mutableStateOf("") }
    // The link for the QR code and the code to type.
    var web by remember { mutableStateOf<Pair<String, String>?>(null) }
    var settingsOpen by remember { mutableStateOf(false) }
    var unplayable by remember { mutableStateOf<IncomingStart?>(null) }
    var stats by remember { mutableStateOf("") }
    var pointer by remember { mutableStateOf<Pointer?>(null) }
    val playback = remember { Playback { info -> activity.runOnUiThread { unplayable = info } } }

    DisposableEffect(Unit) {
        fun show(info: IncomingStart?) {
            if (info?.publisherId != casting?.publisherId) {
                activity.fromPhone = true
                activity.turns = 0
                playback.turn(0)
            }
            casting = info
            if (info == null) pointer = null
            unplayable = null
            stats = ""
            // Turns off the TV's own picture smoothing, which adds a noticeable delay.
            if (Build.VERSION.SDK_INT >= 30) activity.window.setPreferMinimalPostProcessing(info != null)
            if (info != null) {
                activity.window.addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)
                activity.enterImmersive()
            }
        }
        ReceiveBus.onStandby = { p -> activity.runOnUiThread { pin = p } }
        ReceiveBus.onCasting = { info ->
            playback.begin(info)
            activity.runOnUiThread { show(info) }
        }
        ReceiveBus.onEnded = {
            playback.end()
            activity.runOnUiThread { show(null) }
        }
        ReceiveBus.confirmHandler = { name, cb ->
            activity.runOnUiThread { confirmName = name; confirmCb = cb }
        }
        ReceiveBus.onVideo = playback::video
        ReceiveBus.onAudio = playback::audio
        var shape: CursorShape? = null
        var image: ImageBitmap? = null
        ReceiveBus.onCursor = { u ->
            u.shape?.let { s ->
                // Only the first time does a shape come with its pixels.
                if (!s.isReference()) shape = s.also { image = pointerImage(it) }
            }
            val s = shape
            val i = image
            val next = if (u.visible && s != null && i != null) Pointer(i, u.x - s.hotspotX, u.y - s.hotspotY) else null
            activity.runOnUiThread {
                pointer = next
                activity.fromPhone = false
            }
        }
        ReceiveBus.onStats = { loss, kbps, fps ->
            val text = activity.getString(R.string.stats, fps, kbps / 1000f, loss) + "\n" + playback.describe()
            activity.runOnUiThread { stats = text }
        }
        ReceiveBus.current?.let(playback::begin)
        onDispose {
            ReceiveBus.onStandby = null
            ReceiveBus.onCasting = null
            ReceiveBus.onEnded = null
            ReceiveBus.confirmHandler = null
            ReceiveBus.onVideo = null
            ReceiveBus.onAudio = null
            ReceiveBus.onCursor = null
            ReceiveBus.onStats = null
            playback.end()
        }
    }
    // A TV is often on before its network is, and the address can change later.
    LaunchedEffect(Unit) {
        while (true) {
            val ip = NetUtil.ipv4Addresses().firstOrNull()
            address = ip?.let { "$it:${ReceiveBus.port}" } ?: ""
            web = ip?.takeIf { WebNative.available }?.let(WebNative::info)?.split('\n')?.let { it[0] to it[1] }
            delay(3_000)
        }
    }
    BackHandler(settingsOpen) { settingsOpen = false }
    BackHandler(casting != null) { activity.endIncomingCast() }

    Box(Modifier.fillMaxSize().background(Color.Black)) {
        casting?.let { info ->
            CastPicture(info, playback, pointer, activity)
            var labelShown by remember(info.publisherId) { mutableStateOf(true) }
            LaunchedEffect(info.publisherId, activity.turns, activity.hideBars) {
                labelShown = true
                delay(5_000)
                labelShown = false
            }
            val overlay = Modifier.padding(16.dp).background(Color(0xAA000000), RoundedCornerShape(8.dp)).padding(horizontal = 12.dp, vertical = 8.dp)
            if (labelShown) {
                Text(
                    stringResource(R.string.casting_from, info.publisherName) + "\n" + stringResource(R.string.back_stop) +
                        if (isTv && activity.fromPhone) "\n" + stringResource(R.string.keys_phone, stringResource(if (activity.hideBars) R.string.on else R.string.off)) else "",
                    color = Color.White,
                    modifier = Modifier.align(Alignment.TopStart).then(overlay),
                )
            }
            if (activity.showStats) {
                Text(
                    "${info.width}×${info.height} ${info.codec.wire}\n$stats",
                    color = Color.White,
                    modifier = Modifier.align(Alignment.TopEnd).then(overlay),
                )
            }
            unplayable?.let {
                Text(
                    stringResource(R.string.unplayable, "${it.width}×${it.height}"),
                    color = Color.White,
                    fontSize = 20.sp,
                    modifier = Modifier.align(Alignment.Center).then(overlay),
                )
            }
        }
        if (casting == null) {
            Column(
                Modifier.fillMaxSize().background(Color(0xFF0E1116)).verticalScroll(rememberScrollState()).padding(if (isTv) 48.dp else 24.dp),
                horizontalAlignment = Alignment.CenterHorizontally,
                verticalArrangement = Arrangement.Center,
            ) {
                if (settingsOpen) {
                    SettingsBlock(prefs) { settingsOpen = false; activity.restartReceive() }
                } else {
                    val about = @Composable {
                        Text(stringResource(R.string.standby_title), color = Color.White, fontSize = if (isTv) 40.sp else 28.sp, fontWeight = FontWeight.Bold)
                        Spacer(Modifier.height(12.dp))
                        Text(prefs.deviceName, color = Color(0xFF8E98F0), fontSize = if (isTv) 32.sp else 22.sp)
                        Text(
                            if (address.isEmpty()) stringResource(R.string.no_network) else "${stringResource(R.string.local_ip)}  $address",
                            color = Color(0xFFB8C0D0),
                            fontSize = if (isTv) 22.sp else 16.sp,
                        )
                        pin?.let {
                            Spacer(Modifier.height(16.dp))
                            Text("${stringResource(R.string.pin_label)}  $it", color = Color.White, fontSize = if (isTv) 48.sp else 32.sp, fontWeight = FontWeight.Bold)
                        }
                        Spacer(Modifier.height(24.dp))
                        Text(stringResource(R.string.scan_hint), color = Color(0xFF9AA3B5), fontSize = if (isTv) 18.sp else 14.sp)
                        Spacer(Modifier.height(32.dp))
                        val settings = remember { FocusRequester() }
                        // Or the first press after a cast would only bring the focus back.
                        if (isTv) LaunchedEffect(Unit) { settings.requestFocus() }
                        FocusButton(stringResource(R.string.settings), Modifier.focusRequester(settings)) { settingsOpen = true }
                    }
                    val card = web
                    if (isTv && card != null) {
                        Row(horizontalArrangement = Arrangement.spacedBy(48.dp), verticalAlignment = Alignment.CenterVertically) {
                            Column(Modifier.weight(1f), horizontalAlignment = Alignment.CenterHorizontally) { about() }
                            WebCard(card.first, card.second)
                        }
                    } else {
                        about()
                        card?.let {
                            Spacer(Modifier.height(24.dp))
                            WebCard(it.first, it.second)
                        }
                    }
                }
            }
        }
        confirmName?.let { name ->
            val accept = remember { FocusRequester() }
            LaunchedEffect(name) { accept.requestFocus() }
            Column(
                Modifier.align(Alignment.Center).background(Color(0xFF1B2430), RoundedCornerShape(16.dp)).border(2.dp, Color(0xFF8E98F0), RoundedCornerShape(16.dp)).padding(24.dp),
                horizontalAlignment = Alignment.CenterHorizontally,
            ) {
                Text(stringResource(R.string.incoming, name), color = Color.White, fontSize = 20.sp)
                Spacer(Modifier.height(16.dp))
                Row(horizontalArrangement = Arrangement.spacedBy(12.dp)) {
                    FocusButton(stringResource(R.string.accept), Modifier.focusRequester(accept)) { confirmCb?.invoke(true); confirmName = null }
                    FocusButton(stringResource(R.string.reject)) { confirmCb?.invoke(false); confirmName = null }
                }
            }
        }
    }
}

/** The picture, as large as fits, with the sender's black bars pushed off the edges. */
@Composable
private fun CastPicture(info: IncomingStart, playback: Playback, pointer: Pointer?, activity: MainActivity) {
    val turns = activity.turns
    val (w, h) = if (turns % 2 == 1) info.height to info.width else info.width to info.height
    var view by remember { mutableStateOf<SurfaceView?>(null) }
    var bars by remember(info, turns) { mutableStateOf(Bars()) }
    val hide = activity.fromPhone && activity.hideBars
    LaunchedEffect(turns) { playback.turn(turns) }
    // However the cast ends, the app is still here.
    DisposableEffect(Unit) { onDispose { activity.readingBack(false) } }
    LaunchedEffect(view, info, turns, hide) {
        bars = Bars()
        val v = view
        if (!hide || v == null) return@LaunchedEffect
        // Small is enough to find a bar with, and cheap to copy.
        val k = min(1f, 320f / max(w, h))
        val small = Bitmap.createBitmap((w * k).toInt().coerceAtLeast(1), (h * k).toInt().coerceAtLeast(1), Bitmap.Config.ARGB_8888)
        val px = IntArray(small.width * small.height)
        val finder = BlackBars()
        var copies = 0
        while (true) {
            delay(250)
            if (copies == 0) activity.readingBack(true)
            if (!v.copyTo(small)) continue
            if (++copies == 20) activity.readingBack(false)
            bars = withContext(Dispatchers.Default) {
                small.getPixels(px, 0, small.width, 0, 0, small.width, small.height)
                finder.observe(SystemClock.elapsedRealtime(), small.width, small.height) { x, y ->
                    val c = px[y * small.width + x]
                    (AndroidColor.red(c) * 77 + AndroidColor.green(c) * 150 + AndroidColor.blue(c) * 29) shr 8
                }
            }
        }
    }
    BoxWithConstraints(Modifier.fillMaxSize().clipToBounds(), contentAlignment = Alignment.Center) {
        val fit = min(maxWidth.value / w, maxHeight.value / h)
        val zoom by animateFloatAsState(bars.zoom(w.toFloat(), h.toFloat(), maxWidth.value, maxHeight.value), tween(250), label = "bars")
        val size = Modifier.requiredSize((w * fit * zoom).dp, (h * fit * zoom).dp)
        AndroidView(
            factory = { ctx ->
                SurfaceView(ctx).apply {
                    holder.addCallback(object : SurfaceHolder.Callback {
                        override fun surfaceCreated(holder: SurfaceHolder) { playback.setSurface(holder.surface) }
                        override fun surfaceChanged(holder: SurfaceHolder, format: Int, width: Int, height: Int) {}
                        override fun surfaceDestroyed(holder: SurfaceHolder) { playback.setSurface(null) }
                    })
                    view = this
                }
            },
            modifier = size,
        )
        // The pointer is in pixels of the sender's screen. When a slow network makes it send a
        // smaller picture, that is still the size the cast began with.
        val screen = remember(info.publisherId) { info }
        val scr = if (abs(screen.width.toFloat() / screen.height - info.width.toFloat() / info.height) < 0.02f && screen.width > info.width) screen else info
        Canvas(size.clipToBounds()) {
            pointer?.let { p ->
                scale(this.size.width / scr.width, this.size.height / scr.height, Offset.Zero) {
                    drawImage(p.image, Offset(p.x.toFloat(), p.y.toFloat()))
                }
            }
        }
    }
}

/** Returns false when there is nothing to copy yet, or the device does not let us. */
private suspend fun SurfaceView.copyTo(to: Bitmap): Boolean = suspendCancellableCoroutine { done ->
    try {
        PixelCopy.request(this, to, { done.resume(it == PixelCopy.SUCCESS) }, Handler(Looper.getMainLooper()))
    } catch (_: IllegalArgumentException) {
        done.resume(false)
    }
}

@Composable
private fun WebCard(url: String, code: String) {
    val qr = remember(url) {
        val dark = WebNative.qr(url)
        val n = sqrt(dark.size.toFloat()).toInt()
        if (n == 0) return@remember null
        val argb = IntArray(n * n) { if (dark[it] == 1.toByte()) AndroidColor.BLACK else AndroidColor.WHITE }
        Bitmap.createBitmap(argb, n, n, Bitmap.Config.ARGB_8888).asImageBitmap()
    } ?: return
    Column(
        Modifier.background(Color(0xFF1B2430), RoundedCornerShape(16.dp)).padding(24.dp),
        horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.spacedBy(8.dp),
    ) {
        Text(stringResource(R.string.web_title), color = Color.White, fontSize = 20.sp, fontWeight = FontWeight.SemiBold)
        // Scanners need the white margin.
        Image(qr, null, Modifier.background(Color.White, RoundedCornerShape(8.dp)).padding(20.dp).size(200.dp), filterQuality = FilterQuality.None)
        Text(stringResource(R.string.web_hint), color = Color(0xFF9AA3B5), fontSize = 14.sp)
        Text(url.substringBefore("/?"), color = Color.White, fontSize = 18.sp)
        Text(stringResource(R.string.web_code, code), color = Color.White, fontSize = 18.sp)
    }
}

private class Pointer(val image: ImageBitmap, val x: Int, val y: Int)

private fun pointerImage(s: CursorShape): ImageBitmap? {
    if (s.width !in 1..512 || s.height !in 1..512 || s.pixels.size != s.width * s.height * 4) return null
    // BGRA bytes are an ARGB int in little-endian order.
    val argb = IntArray(s.width * s.height)
    ByteBuffer.wrap(s.pixels).order(ByteOrder.LITTLE_ENDIAN).asIntBuffer().get(argb)
    return Bitmap.createBitmap(argb, s.width, s.height, Bitmap.Config.ARGB_8888).asImageBitmap()
}

/** A button whose focus can be made out from the sofa. */
@Composable
private fun FocusButton(label: String, modifier: Modifier = Modifier, onClick: () -> Unit) {
    var focused by remember { mutableStateOf(false) }
    Button(
        onClick,
        modifier.onFocusChanged { focused = it.isFocused },
        border = if (focused) BorderStroke(3.dp, Color.White) else null,
    ) { Text(label) }
}

@Composable
private fun SettingsBlock(prefs: Prefs, onSaved: () -> Unit) {
    var name by remember { mutableStateOf(prefs.deviceName) }
    var pinMode by remember { mutableStateOf(prefs.pinMode) }
    var pin by remember { mutableStateOf(prefs.fixedPin) }
    var confirm by remember { mutableStateOf(prefs.confirmRequired) }
    var web by remember { mutableStateOf(prefs.webReceive) }
    // Not the name field: on a TV, focusing that opens the keyboard over the page.
    val first = remember { FocusRequester() }
    LaunchedEffect(Unit) { first.requestFocus() }
    Column(Modifier.fillMaxWidth()) {
        Text(stringResource(R.string.settings), color = Color.White, fontWeight = FontWeight.SemiBold)
        OutlinedTextField(name, { name = it }, label = { Text(stringResource(R.string.device_name)) }, singleLine = true, modifier = Modifier.fillMaxWidth())
        Text(stringResource(R.string.pin_mode), color = Color.White)
        Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            RoleChip(stringResource(R.string.pin_off), pinMode == PinMode.Off, Modifier.focusRequester(first)) { pinMode = PinMode.Off }
            RoleChip(stringResource(R.string.pin_fixed), pinMode == PinMode.Fixed) { pinMode = PinMode.Fixed }
            RoleChip(stringResource(R.string.pin_random), pinMode == PinMode.Random) { pinMode = PinMode.Random }
        }
        if (pinMode == PinMode.Fixed) {
            OutlinedTextField(pin, { if (it.length <= 4) pin = it.filter { ch -> ch.isDigit() } }, label = { Text(stringResource(R.string.pin_label)) }, singleLine = true, keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Number))
        }
        FocusSwitch(stringResource(R.string.confirm_cast), confirm) { confirm = it }
        if (WebNative.available) FocusSwitch(stringResource(R.string.web_receive), web) { web = it }
        FocusButton(stringResource(R.string.save)) {
            prefs.deviceName = name
            prefs.pinMode = pinMode
            prefs.fixedPin = pin
            prefs.confirmRequired = confirm
            prefs.webReceive = web
            onSaved()
        }
    }
}

/**
 * Kept short and to the left: "down" on a remote goes by the distance between centres, and would
 * skip a switch at the far edge or a full-width row.
 */
@Composable
private fun FocusSwitch(label: String, on: Boolean, onChange: (Boolean) -> Unit) {
    var focused by remember { mutableStateOf(false) }
    Row(
        Modifier
            .padding(vertical = 8.dp)
            .border(if (focused) 2.dp else 0.dp, if (focused) Color.White else Color.Transparent, RoundedCornerShape(12.dp))
            .onFocusChanged { focused = it.isFocused }
            .toggleable(on, onValueChange = onChange)
            .padding(horizontal = 12.dp, vertical = 4.dp),
        horizontalArrangement = Arrangement.spacedBy(16.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Text(label, color = Color.White)
        Switch(on, null)
    }
}

@Composable
private fun FocusCard(onClick: () -> Unit, content: @Composable () -> Unit) {
    var focused by remember { mutableStateOf(false) }
    Column(
        Modifier
            .fillMaxWidth()
            .padding(vertical = 6.dp)
            .border(if (focused) 2.dp else 1.dp, if (focused) Color.White else Color(0xFF2A3344), RoundedCornerShape(12.dp))
            .background(Color(0xFF151B24), RoundedCornerShape(12.dp))
            .onFocusChanged { focused = it.isFocused }
            .focusable()
            .clickable(onClick = onClick)
            .padding(14.dp),
    ) { content() }
}

private fun parseHostPort(text: String): Pair<String, Int> {
    val t = text.trim().removePrefix("zapcast://")
    if (t.isEmpty()) return "" to Zapcast.DEFAULT_SIGNAL_PORT
    val idx = t.lastIndexOf(':')
    return if (idx > 0 && t.substring(idx + 1).all { it.isDigit() }) {
        t.substring(0, idx) to t.substring(idx + 1).toInt()
    } else t to Zapcast.DEFAULT_SIGNAL_PORT
}
