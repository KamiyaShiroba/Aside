package dev.aside.client.ui

import android.app.Activity
import android.content.Context
import android.net.wifi.WifiManager
import android.os.Build
import android.view.SurfaceHolder
import android.view.SurfaceView
import androidx.activity.compose.BackHandler
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.material.icons.outlined.Apps
import androidx.compose.material.icons.outlined.GridView
import androidx.compose.material.icons.outlined.NetworkCheck
import androidx.compose.ui.layout.onSizeChanged
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.aspectRatio
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.widthIn
import androidx.compose.runtime.mutableFloatStateOf
import kotlin.math.roundToInt
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.outlined.Close
import androidx.compose.material.icons.outlined.QueryStats
import androidx.compose.material.icons.outlined.Tune
import androidx.compose.material.icons.outlined.TouchApp
import androidx.compose.material.icons.outlined.Swipe
import androidx.compose.material.icons.outlined.Mouse
import androidx.compose.material.icons.outlined.DesktopWindows
import androidx.compose.material.icons.outlined.Dashboard
import androidx.compose.material.icons.outlined.Visibility
import androidx.compose.material.icons.outlined.Keyboard
import androidx.compose.foundation.layout.offset
import androidx.compose.material.icons.automirrored.outlined.Logout
import dev.aside.client.BarSide
import dev.aside.client.InputMode
import dev.aside.client.InputPrefs
import androidx.compose.material3.Button
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.IconButtonDefaults
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalView
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.compose.ui.viewinterop.AndroidView
import androidx.core.view.WindowCompat
import androidx.core.view.WindowInsetsCompat
import androidx.core.view.WindowInsetsControllerCompat
import dev.aside.client.DiscoveredHost
import dev.aside.client.HostPrefs
import dev.aside.client.Native
import dev.aside.client.R
import dev.aside.client.StreamDevice
import dev.aside.client.StreamInput
import dev.aside.client.StreamStats
import dev.aside.client.WifiLink
import dev.aside.client.parseStreamStats
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.delay
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import kotlinx.coroutines.withContext

/** Full-screen stream of one PC. Back (or ×) ends the session. */
@Composable
fun StreamScreen(host: DiscoveredHost, onExit: () -> Unit) {
    val context = LocalContext.current
    val activity = context as Activity
    val view = LocalView.current
    val device = remember { StreamDevice.of(activity) }
    var stats by remember { mutableStateOf(StreamStats()) }
    var showStats by rememberSaveable { mutableStateOf(false) }
    // Link reminders closed during this stream (M4.4).
    val dismissedReminders = remember { androidx.compose.runtime.mutableStateListOf<Reminder>() }
    // This tablet's choices for this PC (resolution %, fps cap, bitrate), applied live.
    var scale by remember { mutableIntStateOf(HostPrefs.scale(context, host.id)) }
    var fpsCap by remember { mutableIntStateOf(HostPrefs.fps(context, host.id)) }
    // Bitrate per link type: Wi-Fi and USB tethering carry very different loads.
    var wifiBitrate by remember { mutableIntStateOf(HostPrefs.bitrate(context, host.id, usb = false)) }
    var usbBitrate by remember { mutableIntStateOf(HostPrefs.bitrate(context, host.id, usb = true)) }
    // Until the connection says otherwise, the link the computer list showed.
    val onUsb = if (stats.state == "streaming") stats.usb else host.usb
    val bitrate = if (onUsb) usbBitrate else wifiBitrate
    // USB 2.0 tethering carries about 150 Mbit/s in all; streams above 100 Mbit/s queue up on the
    // PC when the picture changes a lot (measured 2026-12-04). Auto stays below that.
    val usb2 = onUsb && stats.usbMbps in 1..480
    val autoCap = if (usb2) USB2_COMFORT_KBPS else Int.MAX_VALUE
    var viewOnly by remember { mutableStateOf(HostPrefs.viewOnly(context, host.id)) }
    var design by remember { mutableStateOf(HostPrefs.design(context, host.id)) }
    // Read from the input listeners (outside composition): always the latest values.
    val inputAllowed = androidx.compose.runtime.rememberUpdatedState(!viewOnly && !host.inputBlocked && !stats.inputBlocked)
    // The cap follows the PC's virtual display orientation (§9.5).
    val streamPortrait = if (stats.width > 0) stats.height > stats.width else device.height > device.width
    val wanted = wanted(device, scale, fpsCap, bitrate, streamPortrait, autoCap, design)
    // The stream started with the list's guess; switch bitrates once the real link is known.
    // The start request used the computer list's guess of the link; once the connection tells
    // the real link (and its USB speed), send the bitrate that goes with it.
    var appliedLink by remember { mutableStateOf(host.usb to Int.MAX_VALUE) }
    LaunchedEffect(onUsb, autoCap, stats.state) {
        val link = onUsb to autoCap
        if (stats.state == "streaming" && link != appliedLink) {
            val before = wanted(device, scale, fpsCap, if (appliedLink.first) usbBitrate else wifiBitrate, streamPortrait, appliedLink.second, design).bitrateKbps
            appliedLink = link
            if (wanted.bitrateKbps != before) Native.streamChange(0, 0, 0, wanted.bitrateKbps)
        }
    }
    var tenBit by remember { mutableStateOf(device.main10 && HostPrefs.tenBit(context, host.id)) }
    var adaptive by remember { mutableStateOf(HostPrefs.adaptive(context, host.id)) }
    // Bumped by "Try again": recreates the SurfaceView, which restarts the stream.
    var attempt by remember { mutableIntStateOf(0) }
    // Side bar, input mode and the tablet-drawn cursor (design §9.7).
    var railOpen by remember { mutableStateOf(false) }
    var panelOpen by remember { mutableStateOf(false) }
    val barSide = remember { InputPrefs.barSide(context) }
    var ballLeft by remember { mutableStateOf(barSide == BarSide.LEFT) }
    var ballY by remember { mutableStateOf(InputPrefs.ballY(context)) }
    var mode by remember { mutableStateOf(InputPrefs.mode(context)) }
    var virtualMouse by remember { mutableStateOf(InputPrefs.virtualMouse(context)) }
    var detachTouch by remember { mutableStateOf(InputPrefs.detachTouch(context) && !virtualMouse) }
    var pointerSpeed by remember { mutableStateOf(InputPrefs.trackpadSpeed(context)) }
    var page by remember { mutableStateOf(PanelPage.MAIN) }
    var cursor by remember { mutableStateOf(androidx.compose.ui.geometry.Offset(0.5f, 0.5f)) }
    var cursorImage by remember { mutableStateOf<CursorImage?>(null) }
    var cursorVisible by remember { mutableStateOf(true) }
    var videoWidthPx by remember { mutableIntStateOf(0) }
    var input by remember { mutableStateOf<StreamInput?>(null) }
    val ownCursor = mode == InputMode.TRACKPAD || virtualMouse
    val detachActive = mode == InputMode.TOUCH && !virtualMouse && detachTouch
    // Keyboard panel (design §9.7) and its input-method text box (§9.10).
    var keyboardOpen by remember { mutableStateOf(false) }
    var kbTab by remember { mutableStateOf(KeyboardTab.IME) }
    val sink = remember { dev.aside.client.ImeSink(context) }
    var composing by remember { mutableStateOf("") }
    var imePassword by remember { mutableStateOf(false) }
    var caret by remember { mutableStateOf<FloatArray?>(null) }
    // Advanced setting (Settings > Advanced): send composition as it changes.
    val liveComposition = remember { context.getSharedPreferences("keyboard", Context.MODE_PRIVATE).getBoolean("live", false) }
    val imeOn = keyboardOpen && kbTab == KeyboardTab.IME && stats.state == "streaming"
    LaunchedEffect(Unit) {
        sink.onComposing = { composing = it }
        sink.allowed = { inputAllowed.value }
        sink.liveComposition = liveComposition
    }
    // While the input-method page is open: the text box has the focus and the soft keyboard,
    // and the PC reports focus changes and its caret (resets the buffer, places the preview).
    LaunchedEffect(imeOn, input) {
        val si = input ?: return@LaunchedEffect
        if (!imeOn) {
            if (si.ime != null) {
                si.ime = null
                Native.streamImeActive(false)
                sink.hideKeyboard()
                si.focus()
            }
            caret = null
            composing = ""
            return@LaunchedEffect
        }
        si.ime = sink
        sink.reset()
        sink.showKeyboard()
        Native.streamImeActive(true)
        var resets = -1f
        var changes = -1f
        while (true) {
            val s = Native.streamIme()
            if (s != null && s.size >= 8 && s[0] != changes) {
                changes = s[0]
                if (resets >= 0f && s[1] != resets) sink.reset()
                resets = s[1]
                imePassword = s[2] != 0f
                sink.setPassword(imePassword)
                caret = if (s[3] != 0f) floatArrayOf(s[4], s[5], s[6], s[7]) else null
            }
            delay(40)
        }
    }
    // Push the mode to the input handler, and keep the PC's cursor out of the picture while
    // the tablet draws its own (sent again after a reconnect by the core).
    LaunchedEffect(mode, pointerSpeed, input, ownCursor, detachActive, stats.state == "streaming") {
        input?.let { it.mode = mode; it.trackpadSpeed = pointerSpeed }
        if (stats.state == "streaming") {
            Native.streamHideCursor(ownCursor)
            Native.streamDetachTouch(detachActive)
        }
    }

    // Device orientation (design §9.5): the tablet turned and the PC's display didn't (held
    // ~1 s, so turning past doesn't ask). With the system's rotation lock on, the app doesn't
    // turn and nothing is asked. "Not now" holds until the two match again.
    val tabletPortrait = androidx.compose.ui.platform.LocalConfiguration.current.orientation == android.content.res.Configuration.ORIENTATION_PORTRAIT
    var askRotate by remember { mutableStateOf(false) }
    var rotateDeclined by remember { mutableStateOf(false) }
    LaunchedEffect(tabletPortrait, streamPortrait, stats.state == "streaming" && stats.width > 0) {
        askRotate = false
        if (stats.state != "streaming" || stats.width == 0) return@LaunchedEffect
        if (tabletPortrait == streamPortrait) {
            rotateDeclined = false
            return@LaunchedEffect
        }
        if (rotateDeclined) return@LaunchedEffect
        delay(1000)
        askRotate = true
    }

    // The PC's own cursor (theme, shape) for the tablet-drawn one.
    LaunchedEffect(ownCursor, stats.state == "streaming") {
        if (!ownCursor || stats.state != "streaming") return@LaunchedEffect
        var seen = -1
        while (true) {
            val serial = Native.streamCursorSerial()
            if (serial != seen) {
                seen = serial
                withContext(Dispatchers.Default) { decodeCursor(Native.streamCursor()) }?.let { (visible, image) ->
                    cursorVisible = visible
                    if (image != null) cursorImage = image
                }
            }
            delay(30)
        }
    }

    BackHandler { onExit() }
    BackHandler(enabled = keyboardOpen) { keyboardOpen = false }

    // Immersive, screen on, low-latency Wi-Fi while streaming (design §6.2, §6.3).
    DisposableEffect(Unit) {
        val window = activity.window
        val insets = WindowCompat.getInsetsController(window, view)
        insets.systemBarsBehavior = WindowInsetsControllerCompat.BEHAVIOR_SHOW_TRANSIENT_BARS_BY_SWIPE
        insets.hide(WindowInsetsCompat.Type.systemBars())
        view.keepScreenOn = true
        val wifi = context.applicationContext.getSystemService(Context.WIFI_SERVICE) as WifiManager
        @Suppress("DEPRECATION")
        val mode = if (Build.VERSION.SDK_INT >= 29) WifiManager.WIFI_MODE_FULL_LOW_LATENCY else WifiManager.WIFI_MODE_FULL_HIGH_PERF
        val lock = wifi.createWifiLock(mode, "aside-stream").apply { setReferenceCounted(false); acquire() }
        // Like moonlight-android: hold high-performance mode as well (some devices only honour one).
        @Suppress("DEPRECATION")
        val perfLock = wifi.createWifiLock(WifiManager.WIFI_MODE_FULL_HIGH_PERF, "aside-stream-perf").apply { setReferenceCounted(false); acquire() }
        // Screen off / app in the background (design §6.3): the surface goes away, which stops
        // the stream (surfaceDestroyed); it reconnects when the surface comes back. Meanwhile
        // let Wi-Fi sleep.
        val lifecycle = (activity as androidx.lifecycle.LifecycleOwner).lifecycle
        val observer = androidx.lifecycle.LifecycleEventObserver { _, e ->
            when (e) {
                androidx.lifecycle.Lifecycle.Event.ON_STOP -> { lock.release(); perfLock.release() }
                androidx.lifecycle.Lifecycle.Event.ON_START -> { lock.acquire(); perfLock.acquire() }
                else -> {}
            }
        }
        lifecycle.addObserver(observer)
        onDispose {
            lifecycle.removeObserver(observer)
            Native.streamStop()
            lock.release()
            perfLock.release()
            view.keepScreenOn = false
            insets.show(WindowInsetsCompat.Type.systemBars())
        }
    }

    var wifi by remember { mutableStateOf<WifiLink?>(null) }
    LaunchedEffect(Unit) {
        var n = 0
        while (true) {
            stats = withContext(Dispatchers.Default) { parseStreamStats(Native.streamStats()) }
            // Wi-Fi band / rate every 2 s; log changes (a switch to 2.4 GHz explains a lot).
            if (n++ % 4 == 0) {
                val now = withContext(Dispatchers.Default) { WifiLink.current(context) }
                if (now?.frequencyMhz != wifi?.frequencyMhz) {
                    android.util.Log.i("aside", "Wi-Fi link: ${now?.band ?: "none"} ${now?.frequencyMhz ?: 0} MHz, ${now?.linkMbps ?: 0} Mbps, RSSI ${now?.rssi ?: 0}")
                }
                wifi = now
            }
            delay(500)
        }
    }

    Box(Modifier.fillMaxSize().background(Color.Black), contentAlignment = Alignment.Center) {
        // Keep the picture's aspect ratio (letterbox when it differs from the screen).
        val video = if (stats.width > 0 && stats.height > 0) Modifier.aspectRatio(stats.width.toFloat() / stats.height) else Modifier.fillMaxSize()
        Box(video.onSizeChanged { videoWidthPx = it.width }) {
        androidx.compose.runtime.key(attempt) {
            AndroidView(
                factory = { ctx ->
                    SurfaceView(ctx).apply {
                        val si = StreamInput(this) { inputAllowed.value }.also { it.attach() }
                        si.onCursor = { x, y -> cursor = androidx.compose.ui.geometry.Offset(x, y) }
                        input = si
                        addOnAttachStateChangeListener(object : android.view.View.OnAttachStateChangeListener {
                            override fun onViewAttachedToWindow(v: android.view.View) {}
                            override fun onViewDetachedFromWindow(v: android.view.View) = si.detach()
                        })
                        holder.addCallback(object : SurfaceHolder.Callback {
                            override fun surfaceCreated(h: SurfaceHolder) {
                                val p = wanted(device, HostPrefs.scale(ctx, host.id), HostPrefs.fps(ctx, host.id), HostPrefs.bitrate(ctx, host.id, host.usb), design = HostPrefs.design(ctx, host.id))
                                Native.streamStart(
                                    host.id, h.surface, p.width, p.height, p.fps, p.bitrateKbps,
                                    device.codecs.joinToString(","),
                                    host.inputBlocked || HostPrefs.viewOnly(ctx, host.id),
                                    device.main10 && HostPrefs.tenBit(ctx, host.id),
                                    // HDR10 capability (0 = none); the PC streams HDR while Windows HDR is on.
                                    device.hdr?.get(0) ?: 0f, device.hdr?.get(1) ?: 0f, device.hdr?.get(2) ?: 0f,
                                )
                                Native.streamAdaptive(HostPrefs.adaptive(ctx, host.id))
                                Native.streamDesign(HostPrefs.design(ctx, host.id))
                            }
                            override fun surfaceChanged(h: SurfaceHolder, format: Int, width: Int, height: Int) {}
                            override fun surfaceDestroyed(h: SurfaceHolder) = Native.streamStop()
                        })
                    }
                },
                modifier = Modifier.fillMaxSize(),
            )
        }
            // The input method's target: present but invisible.
            AndroidView(factory = { sink }, modifier = Modifier.size(1.dp).align(Alignment.TopStart))
            // Composition shown next to the PC's caret, as if typed there.
            val c = caret
            if (imeOn && composing.isNotEmpty() && c != null) {
                val density = androidx.compose.ui.platform.LocalDensity.current
                var boxW by remember { mutableIntStateOf(0) }
                var boxH by remember { mutableIntStateOf(0) }
                Box(Modifier.fillMaxSize().onSizeChanged { boxW = it.width; boxH = it.height }) {
                    Text(
                        composing,
                        color = Color.White,
                        fontSize = 16.sp,
                        modifier = Modifier
                            .offset { androidx.compose.ui.unit.IntOffset((c[0] * boxW).toInt(), ((c[1] + c[3]) * boxH).toInt() + with(density) { 2.dp.roundToPx() }) }
                            .clip(RoundedCornerShape(6.dp)).background(Accent).padding(horizontal = 6.dp, vertical = 2.dp),
                    )
                }
            }
            if (ownCursor && cursorVisible && stats.state == "streaming") {
                LocalCursor(cursor.x, cursor.y, cursorImage, if (stats.width > 0) videoWidthPx.toFloat() / stats.width else 1f)
            }
            if (mode == InputMode.TOUCH && virtualMouse && stats.state == "streaming" && !railOpen && !keyboardOpen) {
                VirtualMouse(
                    cursor.x, cursor.y,
                    onMove = { x, y -> input?.cursorTo(x, y) },
                    onButton = { b, down -> input?.mouseButton(b, down) },
                    onScroll = { input?.scroll(it) },
                    onClose = { virtualMouse = false; InputPrefs.setVirtualMouse(context, false) },
                )
            }
        }

        // Match the display's refresh rate to the stream (design §7.1).
        LaunchedEffect(stats.fps) {
            if (stats.fps > 0) {
                activity.window.attributes = activity.window.attributes.apply { preferredRefreshRate = stats.fps.toFloat() }
            }
        }

        when (stats.state) {
            "streaming" -> if (stats.reconnecting) {
                // Stage 2 (10 s without a picture): dim it, say we're reconnecting.
                Box(Modifier.fillMaxSize().background(Color.Black.copy(alpha = 0.85f)), contentAlignment = Alignment.Center) {
                    Column(
                        Modifier.widthIn(max = 480.dp).clip(RoundedCornerShape(20.dp)).background(Color(0xFF1E1E1E)).padding(24.dp),
                        horizontalAlignment = Alignment.CenterHorizontally,
                    ) {
                        CircularProgressIndicator(color = Color.White)
                        Spacer(Modifier.height(16.dp))
                        Text(stringResource(R.string.stream_reconnecting), color = Color.White, textAlign = TextAlign.Center)
                        Spacer(Modifier.height(20.dp))
                        OutlinedButton(onClick = onExit) { Text(stringResource(R.string.stream_disconnect)) }
                    }
                }
            } else if (stats.stalled) {
                Row(
                    Modifier.align(Alignment.TopCenter).padding(top = 16.dp).clip(RoundedCornerShape(50)).background(Color.Black.copy(alpha = 0.6f)).padding(horizontal = 14.dp, vertical = 8.dp),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    CircularProgressIndicator(Modifier.size(14.dp), color = Color.White, strokeWidth = 2.dp)
                    Spacer(Modifier.size(8.dp))
                    Text(stringResource(R.string.stream_stalled), color = Color.White, fontSize = 13.sp)
                }
            }
            "ended" -> Ended(stats, onRetry = { stats = StreamStats(); attempt++ }, onExit = onExit)
            else -> Connecting(host.name, stats.state == "waiting")
        }

        if (stats.state == "streaming" && !stats.reconnecting) {
            AdaptBanner(stats, Modifier.align(Alignment.TopCenter).padding(top = if (stats.stalled) 60.dp else 16.dp))
            QualityIndicator(stats, Modifier.align(Alignment.TopEnd).padding(12.dp))
        }
        if (showStats && stats.state == "streaming") {
            StatsPanel(stats, wifi, Modifier.align(Alignment.TopStart).padding(12.dp))
        }
        // Link reminders (M4.4), each closable for this stream.
        if (stats.state == "streaming" && !stats.reconnecting) {
            val reminders = buildList {
                // Design §6.2: 2.4 GHz can't carry a high-resolution stream reliably.
                if (!stats.usb && wifi?.is24GHz == true) add(Reminder.WIFI_24 to R.string.stream_wifi_24)
                if (!stats.usb && stats.hostWifi) add(Reminder.HOST_WIFI to R.string.stream_host_wifi)
            }.filter { it.first !in dismissedReminders }
            Column(
                Modifier.align(Alignment.BottomCenter).padding(bottom = 16.dp),
                verticalArrangement = Arrangement.spacedBy(8.dp),
                horizontalAlignment = Alignment.CenterHorizontally,
            ) {
                for ((id, text) in reminders) {
                    ReminderPill(stringResource(text)) { dismissedReminders.add(id) }
                }
            }
        }
        if (mode == InputMode.TRACKPAD && stats.state == "streaming" && !railOpen && !keyboardOpen) {
            PointerButtons(
                stripLeft = ballLeft,
                onButton = { b, down -> input?.mouseButton(b, down) },
                onScroll = { input?.scroll(it) },
            )
        }
        if (askRotate && stats.state == "streaming") {
            androidx.compose.material3.AlertDialog(
                onDismissRequest = { askRotate = false; rotateDeclined = true },
                title = { Text(stringResource(if (tabletPortrait) R.string.rotate_title_portrait else R.string.rotate_title_landscape)) },
                text = { Text(stringResource(R.string.rotate_body)) },
                confirmButton = {
                    androidx.compose.material3.TextButton(onClick = {
                        askRotate = false
                        val p = wanted(device, scale, fpsCap, bitrate, tabletPortrait, autoCap, design)
                        Native.streamChange(p.width, p.height, p.fps, p.bitrateKbps, -1, if (tabletPortrait) 90 else 0)
                    }) { Text(stringResource(R.string.rotate_yes)) }
                },
                dismissButton = {
                    androidx.compose.material3.TextButton(onClick = { askRotate = false; rotateDeclined = true }) { Text(stringResource(R.string.rotate_no)) }
                },
            )
        }
        if (stats.state == "streaming") {
            val locked = host.inputBlocked || stats.inputBlocked
            val close = { railOpen = false; panelOpen = false; page = PanelPage.MAIN }
            if (barSide != BarSide.HIDDEN && !railOpen) {
                FloatingBall(
                    left = ballLeft,
                    yFrac = ballY,
                    onMoved = { l, y ->
                        ballLeft = l; ballY = y
                        InputPrefs.setBarSide(context, if (l) BarSide.LEFT else BarSide.RIGHT)
                        InputPrefs.setBallY(context, y)
                    },
                    onClick = { railOpen = true; panelOpen = true },
                )
            }
            val send = { vks: IntArray -> input?.combo(*vks); close() }
            SideRail(
                left = ballLeft,
                open = railOpen,
                onClose = close,
                items = listOf(
                    BarItem(stringResource(R.string.bar_controls), drawIcon = { ControlsIcon(Modifier.size(26.dp, 24.dp), it) }, active = panelOpen) {
                        panelOpen = !panelOpen; page = PanelPage.MAIN
                    },
                    BarItem(stringResource(R.string.bar_desktop), Icons.Outlined.DesktopWindows) { send(intArrayOf(VK_LWIN, 0x44)) },
                    BarItem(stringResource(R.string.bar_task_view), Icons.Outlined.Dashboard) { send(intArrayOf(VK_LWIN, 0x09)) },
                    BarItem(stringResource(R.string.bar_keyboard), Icons.Outlined.Keyboard, active = keyboardOpen) {
                        close(); keyboardOpen = !keyboardOpen
                    },
                ),
                panel = if (!panelOpen) null else { {
                    when (page) {
                        PanelPage.MAIN -> {
                            Row(horizontalArrangement = Arrangement.spacedBy(10.dp)) {
                                PanelTile(Icons.AutoMirrored.Outlined.Logout, stringResource(R.string.bar_exit)) { onExit() }
                                PanelTile(Icons.Outlined.Visibility, stringResource(R.string.host_view_only), active = viewOnly || locked, enabled = !locked) {
                                    viewOnly = !viewOnly
                                    HostPrefs.setViewOnly(context, host.id, viewOnly)
                                    Native.streamViewOnly(viewOnly)
                                }
                            }
                            if (locked) Text(stringResource(R.string.host_view_only_locked), color = Color.White.copy(alpha = 0.6f), fontSize = 11.sp)
                            PanelTitle(stringResource(R.string.bar_controls))
                            PanelCard {
                                Column(Modifier.padding(8.dp)) {
                                    Segmented(
                                        listOf(stringResource(R.string.bar_mode_touch) to null, stringResource(R.string.bar_mode_trackpad) to null),
                                        mode.ordinal,
                                    ) { mode = InputMode.entries[it]; InputPrefs.setMode(context, mode) }
                                }
                                if (mode == InputMode.TOUCH) {
                                    PanelSwitchRow(stringResource(R.string.panel_virtual_mouse), stringResource(R.string.panel_virtual_mouse_hint), virtualMouse) {
                                        virtualMouse = it; InputPrefs.setVirtualMouse(context, it)
                                        if (it) {
                                            detachTouch = false; InputPrefs.setDetachTouch(context, false)
                                            close()
                                        }
                                    }
                                    PanelSwitchRow(stringResource(R.string.panel_detach_touch), stringResource(R.string.panel_detach_touch_hint), detachTouch) {
                                        detachTouch = it; InputPrefs.setDetachTouch(context, it)
                                        if (it) {
                                            virtualMouse = false; InputPrefs.setVirtualMouse(context, false)
                                        }
                                    }
                                } else {
                                    Row(Modifier.fillMaxWidth().padding(horizontal = 14.dp, vertical = 4.dp), verticalAlignment = Alignment.CenterVertically) {
                                        Text(stringResource(R.string.panel_pointer_speed), color = Color.White, fontSize = 15.sp)
                                        androidx.compose.material3.Slider(
                                            value = pointerSpeed,
                                            onValueChange = { pointerSpeed = (it * 10).toInt() / 10f },
                                            onValueChangeFinished = { InputPrefs.setTrackpadSpeed(context, pointerSpeed) },
                                            valueRange = 0.5f..4f,
                                            colors = androidx.compose.material3.SliderDefaults.colors(thumbColor = Accent, activeTrackColor = Accent),
                                            modifier = Modifier.weight(1f).padding(horizontal = 10.dp),
                                        )
                                        Text("%.1f×".format(pointerSpeed), color = Color.White.copy(alpha = 0.7f), fontSize = 13.sp)
                                    }
                                    Text(stringResource(R.string.panel_pointer_hint), color = Color.White.copy(alpha = 0.5f), fontSize = 11.sp, lineHeight = 14.sp, modifier = Modifier.padding(start = 14.dp, end = 14.dp, bottom = 10.dp))
                                }
                            }
                            PanelCard {
                                PanelLinkRow(Icons.Outlined.DesktopWindows, stringResource(R.string.panel_display), "${wanted.height}p · ${wanted.fps}") { page = PanelPage.DISPLAY }
                                PanelLinkRow(Icons.Outlined.Apps, stringResource(R.string.panel_more)) { page = PanelPage.MORE }
                            }
                            PanelCard {
                                PanelLinkRow(Icons.Outlined.GridView, stringResource(R.string.panel_shortcuts)) { page = PanelPage.SHORTCUTS }
                            }
                        }
                        PanelPage.DISPLAY -> {
                            PanelHeader(stringResource(R.string.panel_display)) { page = PanelPage.MAIN }
                            val apply = { p: Wanted -> Native.streamChange(p.width, p.height, p.fps, p.bitrateKbps) }
                            PanelTitle(stringResource(R.string.display_fps))
                            val rates = device.refreshRates.filter { it >= 30 }.distinct().sorted().takeLast(5)
                            val fpsNow = if (fpsCap > 0) fpsCap else device.maxFps
                            Segmented(rates.map { stringResource(R.string.display_fps_n, it) to null }, rates.indexOf(fpsNow)) { i ->
                                val v = rates[i]
                                fpsCap = if (v == device.maxFps) 0 else v
                                HostPrefs.setFps(context, host.id, fpsCap)
                                apply(wanted(device, scale, fpsCap, bitrate, streamPortrait, autoCap, design))
                            }
                            PanelTitle(stringResource(R.string.display_quality))
                            Segmented(
                                QUALITY.map { (res, v) -> stringResource(res) to wanted(device, v, fpsCap, bitrate, streamPortrait, autoCap, design).let { "${it.width}×${it.height}" } },
                                QUALITY.indexOfFirst { it.second == scale },
                            ) { i ->
                                scale = QUALITY[i].second
                                HostPrefs.setScale(context, host.id, scale)
                                apply(wanted(device, scale, fpsCap, bitrate, streamPortrait, autoCap, design))
                            }
                            // Bitrate for the link in use (Wi-Fi and USB tethering keep their own).
                            val setBitrate = { v: Int ->
                                if (onUsb) usbBitrate = v else wifiBitrate = v
                                HostPrefs.setBitrate(context, host.id, onUsb, v)
                                // Bitrate only: the PC's running encoder takes it (no new session).
                                Native.streamChange(0, 0, 0, wanted(device, scale, fpsCap, v, streamPortrait, autoCap, design).bitrateKbps)
                            }
                            val autoKbps = wanted(device, scale, fpsCap, 0, streamPortrait, autoCap, design).bitrateKbps
                            val presets = if (onUsb) USB_PRESETS else WIFI_PRESETS
                            PanelTitle(stringResource(R.string.bitrate_title, stringResource(if (onUsb) R.string.bitrate_usb else R.string.bitrate_wifi)))
                            // Preset or custom, one at a time (like UU's "预设画质 | 自定义码率").
                            // Each side remembers its last value, so switching back restores it.
                            var custom by remember(onUsb) { mutableStateOf(HostPrefs.bitrateCustom(context, host.id, onUsb)) }
                            Column(
                                Modifier.fillMaxWidth().clip(RoundedCornerShape(14.dp)).background(Color.White.copy(alpha = 0.06f)).padding(6.dp),
                                verticalArrangement = Arrangement.spacedBy(6.dp),
                            ) {
                                Segmented(
                                    listOf(stringResource(R.string.bitrate_tab_preset) to null, stringResource(R.string.bitrate_tab_custom) to null),
                                    if (custom) 1 else 0,
                                ) { i ->
                                    val c = i == 1
                                    if (c != custom) {
                                        custom = c
                                        HostPrefs.setBitrateCustom(context, host.id, onUsb, c)
                                        setBitrate(
                                            if (c) HostPrefs.customKbps(context, host.id, onUsb).takeIf { it > 0 } ?: ((autoKbps / 5000 * 5000).coerceIn(BITRATE_MIN, BITRATE_MAX))
                                            else HostPrefs.presetKbps(context, host.id, onUsb),
                                        )
                                    }
                                }
                                if (!custom) {
                                    Segmented(
                                        listOf(stringResource(R.string.bitrate_auto) to "${autoKbps / 1000} Mbps") +
                                            presets.zip(listOf(R.string.bitrate_low, R.string.bitrate_mid, R.string.bitrate_high)).map { (v, res) -> stringResource(res) to "${v / 1000} Mbps" },
                                        if (bitrate == 0) 0 else presets.indexOf(bitrate).let { if (it >= 0) it + 1 else -1 },
                                    ) { i ->
                                        val v = if (i == 0) 0 else presets[i - 1]
                                        HostPrefs.setPresetKbps(context, host.id, onUsb, v)
                                        setBitrate(v)
                                    }
                                } else {
                                    var mbps by remember(bitrate) { mutableFloatStateOf((if (bitrate == 0) autoKbps else bitrate) / 1000f) }
                                    Row(Modifier.fillMaxWidth().padding(horizontal = 8.dp), verticalAlignment = Alignment.CenterVertically) {
                                        androidx.compose.material3.Slider(
                                            value = mbps,
                                            onValueChange = { mbps = (it / 5).roundToInt() * 5f },
                                            onValueChangeFinished = {
                                                val v = mbps.toInt() * 1000
                                                HostPrefs.setCustomKbps(context, host.id, onUsb, v)
                                                setBitrate(v)
                                            },
                                            valueRange = BITRATE_MIN / 1000f..BITRATE_MAX / 1000f,
                                            colors = androidx.compose.material3.SliderDefaults.colors(thumbColor = Accent, activeTrackColor = Accent),
                                            modifier = Modifier.weight(1f).padding(end = 10.dp),
                                        )
                                        Text("${mbps.toInt()} Mbps", color = Color.White, fontSize = 13.sp, modifier = Modifier.widthIn(min = 72.dp))
                                    }
                                }
                            }
                            if (!onUsb && bitrate > USB2_COMFORT_KBPS) {
                                Text(stringResource(R.string.stream_menu_bitrate_high), color = Color.White.copy(alpha = 0.5f), fontSize = 11.sp)
                            }
                            // Adaptation (M4.3): lowers the bitrate when the network gets worse.
                            PanelCard {
                                PanelSwitchRow(
                                    stringResource(R.string.bitrate_adaptive),
                                    stringResource(if (adaptive) R.string.bitrate_adaptive_on else R.string.bitrate_adaptive_off),
                                    adaptive,
                                ) {
                                    adaptive = it
                                    HostPrefs.setAdaptive(context, host.id, it)
                                    Native.streamAdaptive(it)
                                }
                                if (adaptive && stats.targetKbps > 0 && stats.bitrateKbps < stats.targetKbps) {
                                    Text(
                                        stringResource(R.string.bitrate_reduced, stats.bitrateKbps / 1000),
                                        color = Color.White.copy(alpha = 0.5f), fontSize = 11.sp,
                                        modifier = Modifier.padding(start = 14.dp, end = 14.dp, bottom = 10.dp),
                                    )
                                }
                            }
                            // Design mode (design §8.1): detail and colour over smoothness.
                            PanelCard {
                                PanelSwitchRow(stringResource(R.string.display_design), stringResource(R.string.display_design_hint), design) {
                                    design = it
                                    HostPrefs.setDesign(context, host.id, it)
                                    Native.streamDesign(it)
                                    if (it && device.main10 && !tenBit) {
                                        tenBit = true
                                        HostPrefs.setTenBit(context, host.id, true)
                                        Native.streamChange(0, 0, 0, 0, 1, -1)
                                    }
                                    // Auto bitrate is higher in design mode.
                                    if (bitrate == 0) Native.streamChange(0, 0, 0, wanted(device, scale, fpsCap, 0, streamPortrait, autoCap, it).bitrateKbps)
                                }
                                if (design && stats.quality != "good") {
                                    Text(
                                        stringResource(R.string.design_insufficient),
                                        color = Color(0xFFFF9F0A), fontSize = 11.sp,
                                        modifier = Modifier.padding(start = 14.dp, end = 14.dp, bottom = 10.dp),
                                    )
                                }
                            }
                            if (device.main10) {
                                PanelCard {
                                    PanelSwitchRow(stringResource(R.string.display_ten_bit), stringResource(R.string.display_ten_bit_hint), tenBit) {
                                        tenBit = it
                                        HostPrefs.setTenBit(context, host.id, it)
                                        Native.streamChange(0, 0, 0, 0, if (it) 1 else 0, -1)
                                    }
                                }
                            }
                            Text(stringResource(R.string.display_colour_hint), color = Color.White.copy(alpha = 0.5f), fontSize = 11.sp, lineHeight = 14.sp)
                            Text(
                                stringResource(R.string.display_now, "${wanted.width}×${wanted.height} · ${wanted.fps} fps · ${wanted.bitrateKbps / 1000} Mbps"),
                                color = Color.White.copy(alpha = 0.5f), fontSize = 11.sp,
                            )
                        }
                        PanelPage.MORE -> {
                            PanelHeader(stringResource(R.string.panel_more)) { page = PanelPage.MAIN }
                            PanelCard {
                                PanelLinkRow(Icons.Outlined.NetworkCheck, stringResource(R.string.more_network), "%.0f ms".format(stats.hostLatencyMs + stats.decodeLatencyMs)) { page = PanelPage.NETWORK }
                            }
                            PanelCard {
                                PanelLinkRow(Icons.Outlined.TouchApp, stringResource(R.string.more_guide)) { page = PanelPage.GUIDE }
                            }
                        }
                        PanelPage.NETWORK -> {
                            PanelHeader(stringResource(R.string.more_network)) { page = PanelPage.MORE }
                            PanelCard {
                                Column(Modifier.padding(vertical = 6.dp)) {
                                    PanelInfoRow(stringResource(R.string.net_pc_latency), "%.1f ms".format(stats.hostLatencyMs))
                                    PanelInfoRow(stringResource(R.string.net_decode), "%.1f ms".format(stats.decodeLatencyMs))
                                    PanelInfoRow(stringResource(R.string.net_fps), if (stats.idle) stringResource(R.string.stream_stats_idle) else "%.0f / %.0f".format(stats.receivedFps, stats.renderedFps))
                                    PanelInfoRow(stringResource(R.string.net_bitrate), "%.1f Mbps".format(stats.mbps))
                                    PanelInfoRow(stringResource(R.string.net_rtt), if (stats.rttMs > 0) "%.0f ms".format(stats.rttMs) else "—")
                                    PanelInfoRow(stringResource(R.string.net_resolution), "${stats.width}×${stats.height} · ${stats.fps} fps")
                                    PanelInfoRow(stringResource(R.string.net_codec), "${stats.codec.uppercase()} · ${stats.bitDepth}-bit · BT.709 · ${stats.bitrateKbps / 1000} Mbps")
                                    PanelInfoRow(stringResource(R.string.net_lost), "${stats.lostFrames} / ${stats.skippedFrames}")
                                    PanelInfoRow(stringResource(R.string.net_fec), "${stats.recoveredShards}")
                                    PanelInfoRow(stringResource(R.string.net_link), if (stats.usb) stats.usbLabel else wifi?.let { "Wi-Fi ${it.band} · ${it.linkMbps} Mbps · ${it.rssi} dBm" } ?: "—")
                                    // Design §7.2: a USB 3 tablet held back to USB 2.0 by the cable or port.
                                    if (stats.usb && stats.usbMbps in 1..480 && stats.usbCapableMbps > stats.usbMbps) {
                                        Text(
                                            stringResource(R.string.net_usb_held_back),
                                            color = Color.White.copy(alpha = 0.65f),
                                            fontSize = 12.sp,
                                            modifier = Modifier.padding(horizontal = 14.dp, vertical = 4.dp),
                                        )
                                    }
                                }
                            }
                            PanelCard {
                                PanelSwitchRow(stringResource(R.string.net_pin), checked = showStats) { showStats = it }
                            }
                        }
                        PanelPage.GUIDE -> {
                            PanelHeader(stringResource(R.string.more_guide)) { page = PanelPage.MORE }
                            listOf(R.string.guide_touch, R.string.guide_pointer, R.string.guide_virtual, R.string.guide_pen).forEach {
                                PanelCard { Text(stringResource(it), color = Color.White.copy(alpha = 0.85f), fontSize = 13.sp, lineHeight = 19.sp, modifier = Modifier.padding(14.dp)) }
                            }
                        }
                        PanelPage.SHORTCUTS -> {
                            PanelHeader(stringResource(R.string.panel_shortcuts)) { page = PanelPage.MAIN }
                            SHORTCUTS.chunked(2).forEach { row ->
                                Row(horizontalArrangement = Arrangement.spacedBy(10.dp)) {
                                    row.forEach { sc ->
                                        Column(
                                            Modifier.weight(1f).clip(RoundedCornerShape(14.dp)).background(Color.White.copy(alpha = 0.08f))
                                                .clickable { send(sc.vks) }.padding(vertical = 12.dp, horizontal = 12.dp),
                                        ) {
                                            Text(stringResource(sc.label), color = Color.White, fontSize = 14.sp)
                                            Text(sc.keys, color = Color.White.copy(alpha = 0.5f), fontSize = 11.sp)
                                        }
                                    }
                                    if (row.size == 1) Spacer(Modifier.weight(1f))
                                }
                            }
                        }
                    }
                } },
            )
            if (keyboardOpen) {
                KeyboardPanel(
                    tab = kbTab,
                    onTab = { kbTab = it },
                    onClose = { keyboardOpen = false },
                    key = { vk, down -> if (inputAllowed.value) { Native.inputKey(vk, down, 0); Native.inputFlush() } },
                    onKeys = { if (imeOn) sink.reset() },
                    composing = composing,
                    password = imePassword,
                    onShowIme = { sink.showKeyboard() },
                )
            }
        }
    }
}

/** Native.streamCursor() -> (visible, image or null when unusable). */
private fun decodeCursor(b: ByteArray): Pair<Boolean, CursorImage?>? {
    if (b.size < 17) return null
    val buf = java.nio.ByteBuffer.wrap(b).order(java.nio.ByteOrder.LITTLE_ENDIAN)
    val visible = buf.get(0).toInt() != 0
    val w = buf.getInt(1); val h = buf.getInt(5); val hx = buf.getInt(9); val hy = buf.getInt(13)
    if (w <= 0 || h <= 0 || b.size != 17 + w * h * 4) return visible to null
    val bmp = android.graphics.Bitmap.createBitmap(w, h, android.graphics.Bitmap.Config.ARGB_8888)
    // ARGB_8888 is RGBA in memory, premultiplied - what the PC sends.
    bmp.copyPixelsFromBuffer(java.nio.ByteBuffer.wrap(b.copyOfRange(17, b.size)))
    return visible to CursorImage(bmp.asImageBitmap(), hx, hy)
}

private enum class PanelPage { MAIN, DISPLAY, MORE, NETWORK, GUIDE, SHORTCUTS }

/** Quality presets: receive resolution as a share of the tablet's. */
private val QUALITY = listOf(R.string.quality_low_latency to 50, R.string.quality_balanced to 75, R.string.quality_high to 100)
/** Custom bitrate range (kbps), in 5 Mbps steps. */
private const val BITRATE_MIN = 10_000
private const val BITRATE_MAX = 300_000
/** Above this, Wi-Fi and USB 2.0 tethering start to stutter when the picture changes a lot. */
private const val USB2_COMFORT_KBPS = 100_000
/** Bitrate presets per link (low / medium / high), kbps. */
private const val DESIGN_AUTO_MAX = 200_000
private val WIFI_PRESETS = listOf(30_000, 60_000, 100_000)
private val USB_PRESETS = listOf(50_000, 100_000, 150_000)

private class Shortcut(val label: Int, val keys: String, vararg val vks: Int)

private val SHORTCUTS = listOf(
    Shortcut(R.string.sc_start, "Win", 0x5B),
    Shortcut(R.string.sc_alt_tab, "Alt+Tab", 0x12, 0x09),
    Shortcut(R.string.sc_close, "Alt+F4", 0x12, 0x73),
    Shortcut(R.string.sc_explorer, "Win+E", 0x5B, 0x45),
    Shortcut(R.string.sc_screenshot, "Win+Shift+S", 0x5B, 0x10, 0x53),
    Shortcut(R.string.sc_task_manager, "Ctrl+Shift+Esc", 0x11, 0x10, 0x1B),
    Shortcut(R.string.sc_settings, "Win+I", 0x5B, 0x49),
    Shortcut(R.string.sc_run, "Win+R", 0x5B, 0x52),
    Shortcut(R.string.sc_notifications, "Win+N", 0x5B, 0x4E),
    Shortcut(R.string.sc_emoji, "Win+.", 0x5B, 0xBE),
)

/** What the tablet asks for: receive cap, frame rate, bitrate. */
private const val VK_LWIN = 0x5B

private data class Wanted(val width: Int, val height: Int, val fps: Int, val bitrateKbps: Int)

/** [portrait]: the cap's orientation (that of the PC's virtual display). */
private fun wanted(d: StreamDevice, scale: Int, fpsCap: Int, bitrate: Int, portrait: Boolean = d.height > d.width, autoCap: Int = Int.MAX_VALUE, design: Boolean = false): Wanted {
    val (dw, dh) = if (portrait) minOf(d.width, d.height) to maxOf(d.width, d.height) else maxOf(d.width, d.height) to minOf(d.width, d.height)
    val w = (dw * scale / 100) and 1.inv()
    val h = (dh * scale / 100) and 1.inv()
    val fps = if (fpsCap > 0) fpsCap else d.maxFps
    // Design mode: auto gives 1.5x (detail and colour over smoothness, design §8.1).
    val auto = StreamDevice.defaultBitrateKbps(w, h, fps).let { if (design) minOf(it * 3 / 2, DESIGN_AUTO_MAX) else it }
    return Wanted(w, h, fps, if (bitrate > 0) bitrate else minOf(auto, autoCap))
}

@Composable
private fun SmallButton(icon: androidx.compose.ui.graphics.vector.ImageVector, onClick: () -> Unit) {
    IconButton(
        onClick = onClick,
        colors = IconButtonDefaults.iconButtonColors(containerColor = Color.Black.copy(alpha = 0.35f), contentColor = Color.White.copy(alpha = 0.8f)),
        modifier = Modifier.size(36.dp),
    ) { Icon(icon, contentDescription = null, modifier = Modifier.size(18.dp)) }
}

@Composable
private fun Connecting(name: String, waiting: Boolean) {
    Column(horizontalAlignment = Alignment.CenterHorizontally) {
        CircularProgressIndicator(color = Color.White)
        Spacer(Modifier.height(16.dp))
        Text(
            if (waiting) stringResource(R.string.stream_waiting, name) else stringResource(R.string.stream_connecting, name),
            color = Color.White,
            textAlign = TextAlign.Center,
        )
    }
}

@Composable
private fun Ended(stats: StreamStats, onRetry: () -> Unit, onExit: () -> Unit) {
    val text = when (stats.error) {
        "denied" -> stringResource(R.string.stream_err_denied)
        "unreachable", "timeout" -> stringResource(R.string.stream_err_unreachable)
        "unpairedByHost", "notPaired" -> stringResource(R.string.computers_unpaired_by_host)
        "connectionLost" -> stringResource(R.string.stream_err_lost)
        "hostEnded" -> stringResource(R.string.stream_err_host_ended, stats.message ?: "")
        "decoder", "unsupportedCodec" -> stringResource(R.string.stream_err_decoder)
        null -> stringResource(R.string.stream_ended)
        else -> stringResource(R.string.stream_err_failed, stats.message ?: "")
    }
    Column(
        Modifier.widthIn(max = 520.dp).clip(RoundedCornerShape(20.dp)).background(Color(0xFF1E1E1E)).padding(24.dp),
        horizontalAlignment = Alignment.CenterHorizontally,
    ) {
        Text(text, color = Color.White, textAlign = TextAlign.Center)
        Spacer(Modifier.height(20.dp))
        Row(horizontalArrangement = Arrangement.spacedBy(12.dp)) {
            OutlinedButton(onClick = onExit) { Text(stringResource(R.string.stream_back)) }
            Button(onClick = onRetry) { Text(stringResource(R.string.stream_retry)) }
        }
    }
}

/** Link reminders (M4.4): conditions on the tablet's or the PC's side that cost smoothness. */
private enum class Reminder { WIFI_24, HOST_WIFI }

/** One reminder: amber pill with a close button; stays until closed or the condition ends. */
@Composable
private fun ReminderPill(text: String, onClose: () -> Unit) {
    Row(
        Modifier.clip(RoundedCornerShape(50)).background(Color(0xCC8A5300)).padding(start = 14.dp, end = 4.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Text(text, color = Color.White, fontSize = 13.sp, modifier = Modifier.padding(vertical = 8.dp))
        androidx.compose.material3.IconButton(onClick = onClose, modifier = Modifier.size(32.dp)) {
            androidx.compose.material3.Icon(Icons.Outlined.Close, stringResource(R.string.reminder_close), tint = Color.White, modifier = Modifier.size(16.dp))
        }
    }
}

/** "Bitrate lowered" (or frame rate, resolution) for 4 s after each step down (design §7.4). */
@Composable
private fun AdaptBanner(stats: StreamStats, modifier: Modifier) {
    var shownFor by remember { mutableIntStateOf(stats.adaptSerial) }
    var visible by remember { mutableStateOf(false) }
    LaunchedEffect(stats.adaptSerial) {
        if (stats.adaptSerial != shownFor) {
            shownFor = stats.adaptSerial
            visible = true
            delay(4000)
            visible = false
        }
    }
    if (!visible) return
    val cause = stringResource(
        when (stats.adaptReason) {
            "delay" -> R.string.adapt_cause_delay
            "probe" -> R.string.adapt_cause_probe
            else -> R.string.adapt_cause_loss
        },
    )
    val text = when (stats.adaptKind) {
        "fps" -> stringResource(R.string.adapt_fps, cause, stats.adaptValue)
        "resolution" -> stringResource(R.string.adapt_resolution, cause, stats.adaptValue)
        else -> stringResource(R.string.adapt_bitrate, cause, stats.adaptValue)
    }
    Column(
        modifier.clip(RoundedCornerShape(18.dp)).background(Color.Black.copy(alpha = 0.6f)).padding(horizontal = 14.dp, vertical = 8.dp),
        horizontalAlignment = Alignment.CenterHorizontally,
    ) {
        Text(text, color = Color.White, fontSize = 13.sp)
        if (stats.design) Text(stringResource(R.string.design_insufficient), color = Color.White.copy(alpha = 0.7f), fontSize = 11.sp)
    }
}

/**
 * Connection indicator (design §9.8): hidden while good; 2 orange bars while the bitrate is
 * lowered; 1 red bar right after loss or queueing; 3 green bars for 1 s when it recovers.
 */
@Composable
private fun QualityIndicator(stats: StreamStats, modifier: Modifier) {
    var recovered by remember { mutableStateOf(false) }
    var last by remember { mutableStateOf(stats.quality) }
    LaunchedEffect(stats.quality) {
        if (stats.quality == "good" && last != "good") {
            recovered = true
            last = stats.quality
            delay(1000)
            recovered = false
        } else {
            last = stats.quality
        }
    }
    val (bars, color, label) = when {
        stats.quality == "poor" -> Triple(1, Color(0xFFFF453A), R.string.quality_poor)
        stats.quality == "reduced" -> Triple(2, Color(0xFFFF9F0A), R.string.quality_reduced)
        recovered -> Triple(3, Color(0xFF30D158), R.string.quality_good)
        else -> return
    }
    val desc = stringResource(label)
    Row(
        modifier.clip(RoundedCornerShape(10.dp)).background(Color.Black.copy(alpha = 0.5f)).padding(horizontal = 8.dp, vertical = 6.dp)
            .semantics { contentDescription = desc },
        verticalAlignment = Alignment.Bottom,
        horizontalArrangement = Arrangement.spacedBy(3.dp),
    ) {
        Text(if (stats.usb) "USB" else "Wi-Fi", color = Color.White.copy(alpha = 0.8f), fontSize = 10.sp, modifier = Modifier.padding(end = 3.dp))
        for (i in 1..3) {
            Box(
                Modifier.size(width = 4.dp, height = (4 + i * 3).dp).clip(RoundedCornerShape(1.dp))
                    .background(if (i <= bars) color else Color.White.copy(alpha = 0.25f)),
            )
        }
    }
}

/** Detailed statistics (design §9.8). */
@Composable
private fun StatsPanel(s: StreamStats, wifi: WifiLink?, modifier: Modifier) {
    val lines = buildList {
        add("${s.width}×${s.height} · ${s.fps} fps · ${s.codec.uppercase()} · ${s.bitrateKbps / 1000} Mbps")
        if (s.idle) add(stringResource(R.string.stream_stats_idle))
        else add(stringResource(R.string.stream_stats_rates, "%.1f".format(s.receivedFps), "%.1f".format(s.renderedFps), "%.1f".format(s.mbps)))
        add(stringResource(R.string.stream_stats_latency, "%.1f".format(s.hostLatencyMs), "%.1f".format(s.decodeLatencyMs)))
        add(stringResource(R.string.stream_stats_loss, s.lostFrames, s.skippedFrames, s.recoveredShards))
        add(if (s.usb) s.usbLabel else wifi?.let { "Wi-Fi ${it.band} · ${it.linkMbps} Mbps · ${it.rssi} dBm" } ?: "Wi-Fi —")
    }
    Column(modifier.clip(RoundedCornerShape(10.dp)).background(Color.Black.copy(alpha = 0.55f)).padding(horizontal = 12.dp, vertical = 8.dp)) {
        lines.forEach { Text(it, color = Color.White, fontSize = 12.sp, fontFamily = FontFamily.Monospace) }
    }
}
