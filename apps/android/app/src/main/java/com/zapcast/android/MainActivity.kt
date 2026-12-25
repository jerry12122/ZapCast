package com.zapcast.android

import android.Manifest
import android.app.Activity
import android.content.Intent
import android.content.pm.PackageManager
import android.media.projection.MediaProjectionManager
import android.os.Build
import android.os.Bundle
import android.view.KeyEvent
import android.view.SurfaceHolder
import android.view.SurfaceView
import android.view.View
import android.view.WindowManager
import androidx.activity.ComponentActivity
import androidx.activity.compose.BackHandler
import androidx.activity.compose.setContent
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.focusable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.aspectRatio
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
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
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.focus.onFocusChanged
import androidx.compose.ui.graphics.Color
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
import com.zapcast.android.sender.CastBus
import com.zapcast.android.sender.CastForegroundService
import com.zapcast.protocol.FoundViewer
import com.zapcast.protocol.IncomingStart
import com.zapcast.protocol.PinMode
import com.zapcast.protocol.PublisherEvent
import com.zapcast.protocol.Zapcast
import kotlinx.coroutines.delay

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

    /** OK / Info on the remote, while a cast is showing. */
    var showStats by mutableStateOf(false)
        private set

    override fun onKeyDown(keyCode: Int, event: KeyEvent): Boolean {
        if (ReceiveBus.current != null && keyCode in STATS_KEYS) {
            showStats = !showStats
            return true
        }
        return super.onKeyDown(keyCode, event)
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
    var settingsOpen by remember { mutableStateOf(false) }
    var unplayable by remember { mutableStateOf<IncomingStart?>(null) }
    var stats by remember { mutableStateOf("") }
    val playback = remember { Playback { info -> activity.runOnUiThread { unplayable = info } } }

    DisposableEffect(Unit) {
        fun show(info: IncomingStart?) {
            casting = info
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
            ReceiveBus.onStats = null
            playback.end()
        }
    }
    // A TV is often on before its network is, and the address can change later.
    LaunchedEffect(Unit) {
        while (true) {
            address = NetUtil.ipv4Addresses().firstOrNull()?.let { "$it:${ReceiveBus.port}" } ?: ""
            delay(3_000)
        }
    }
    BackHandler(settingsOpen) { settingsOpen = false }
    BackHandler(casting != null) { activity.endIncomingCast() }

    Box(Modifier.fillMaxSize().background(Color.Black)) {
        casting?.let { info ->
            AndroidView(
                factory = { ctx ->
                    SurfaceView(ctx).apply {
                        holder.addCallback(object : SurfaceHolder.Callback {
                            override fun surfaceCreated(holder: SurfaceHolder) { playback.setSurface(holder.surface) }
                            override fun surfaceChanged(holder: SurfaceHolder, format: Int, width: Int, height: Int) {}
                            override fun surfaceDestroyed(holder: SurfaceHolder) { playback.setSurface(null) }
                        })
                    }
                },
                modifier = Modifier.align(Alignment.Center).aspectRatio(info.width.toFloat() / info.height.coerceAtLeast(1)),
            )
            var labelShown by remember(info.publisherId) { mutableStateOf(true) }
            LaunchedEffect(info.publisherId) { delay(5_000); labelShown = false }
            val overlay = Modifier.padding(16.dp).background(Color(0xAA000000), RoundedCornerShape(8.dp)).padding(horizontal = 12.dp, vertical = 8.dp)
            if (labelShown) {
                Text(
                    stringResource(R.string.casting_from, info.publisherName) + "\n" + stringResource(R.string.back_stop),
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
                    FocusButton(stringResource(R.string.settings)) { settingsOpen = true }
                }
            }
        }
        confirmName?.let { name ->
            val accept = remember { FocusRequester() }
            LaunchedEffect(name) { accept.requestFocus() }
            Column(
                Modifier.align(Alignment.Center).background(Color(0xFF1B2430), RoundedCornerShape(16.dp)).padding(24.dp),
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
        // Kept short and to the left: "down" on a remote goes by the distance between centres,
        // and would skip a switch at the far edge or a full-width row.
        var confirmFocused by remember { mutableStateOf(false) }
        Row(
            Modifier
                .padding(vertical = 8.dp)
                .border(if (confirmFocused) 2.dp else 0.dp, if (confirmFocused) Color.White else Color.Transparent, RoundedCornerShape(12.dp))
                .onFocusChanged { confirmFocused = it.isFocused }
                .toggleable(confirm) { confirm = it }
                .padding(horizontal = 12.dp, vertical = 4.dp),
            horizontalArrangement = Arrangement.spacedBy(16.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Text(stringResource(R.string.confirm_cast), color = Color.White)
            Switch(confirm, null)
        }
        FocusButton(stringResource(R.string.save)) {
            prefs.deviceName = name
            prefs.pinMode = pinMode
            prefs.fixedPin = pin
            prefs.confirmRequired = confirm
            onSaved()
        }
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
