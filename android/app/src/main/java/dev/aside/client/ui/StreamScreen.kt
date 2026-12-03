package dev.aside.client.ui

import android.app.Activity
import android.content.Context
import android.net.wifi.WifiManager
import android.os.Build
import android.view.SurfaceHolder
import android.view.SurfaceView
import androidx.activity.compose.BackHandler
import androidx.compose.foundation.background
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
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.outlined.Close
import androidx.compose.material.icons.outlined.QueryStats
import androidx.compose.material.icons.outlined.Tune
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
    var showMenu by remember { mutableStateOf(false) }
    // This tablet's choices for this PC (resolution %, fps cap, bitrate), applied live.
    var scale by remember { mutableIntStateOf(HostPrefs.scale(context, host.id)) }
    var fpsCap by remember { mutableIntStateOf(HostPrefs.fps(context, host.id)) }
    var bitrate by remember { mutableIntStateOf(HostPrefs.bitrate(context, host.id)) }
    var viewOnly by remember { mutableStateOf(HostPrefs.viewOnly(context, host.id)) }
    // Read from the input listeners (outside composition): always the latest values.
    val inputAllowed = androidx.compose.runtime.rememberUpdatedState(!viewOnly && !host.inputBlocked && !stats.inputBlocked)
    val wanted = wanted(device, scale, fpsCap, bitrate)
    // Bumped by "Try again": recreates the SurfaceView, which restarts the stream.
    var attempt by remember { mutableIntStateOf(0) }

    BackHandler { onExit() }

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
        onDispose {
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
        androidx.compose.runtime.key(attempt) {
            AndroidView(
                factory = { ctx ->
                    SurfaceView(ctx).apply {
                        val input = StreamInput(this) { inputAllowed.value }.also { it.attach() }
                        addOnAttachStateChangeListener(object : android.view.View.OnAttachStateChangeListener {
                            override fun onViewAttachedToWindow(v: android.view.View) {}
                            override fun onViewDetachedFromWindow(v: android.view.View) = input.detach()
                        })
                        holder.addCallback(object : SurfaceHolder.Callback {
                            override fun surfaceCreated(h: SurfaceHolder) {
                                val p = wanted(device, HostPrefs.scale(ctx, host.id), HostPrefs.fps(ctx, host.id), HostPrefs.bitrate(ctx, host.id))
                                Native.streamStart(
                                    host.id, h.surface, p.width, p.height, p.fps, p.bitrateKbps,
                                    device.codecs.joinToString(","),
                                    host.inputBlocked || HostPrefs.viewOnly(ctx, host.id),
                                )
                            }
                            override fun surfaceChanged(h: SurfaceHolder, format: Int, width: Int, height: Int) {}
                            override fun surfaceDestroyed(h: SurfaceHolder) = Native.streamStop()
                        })
                    }
                },
                modifier = video,
            )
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

        if (showStats && stats.state == "streaming") {
            StatsPanel(stats, wifi, Modifier.align(Alignment.TopStart).padding(12.dp))
        }
        // Design §6.2: 2.4 GHz can't carry a high-resolution stream reliably.
        if (wifi?.is24GHz == true && stats.state == "streaming" && !stats.reconnecting) {
            Row(
                Modifier.align(Alignment.BottomCenter).padding(bottom = 16.dp).clip(RoundedCornerShape(50)).background(Color(0xCC8A5300)).padding(horizontal = 14.dp, vertical = 8.dp),
            ) { Text(stringResource(R.string.stream_wifi_24), color = Color.White, fontSize = 13.sp) }
        }
        if (showMenu && stats.state == "streaming") {
            val apply = { p: Wanted -> Native.streamChange(p.width, p.height, p.fps, p.bitrateKbps) }
            StreamMenu(
                device, scale, fpsCap, bitrate, wanted,
                onScale = { scale = it; HostPrefs.setScale(context, host.id, it); apply(wanted(device, it, fpsCap, bitrate)) },
                onFps = { fpsCap = it; HostPrefs.setFps(context, host.id, it); apply(wanted(device, scale, it, bitrate)) },
                onBitrate = { bitrate = it; HostPrefs.setBitrate(context, host.id, it); apply(wanted(device, scale, fpsCap, it)) },
                viewOnly = viewOnly || host.inputBlocked || stats.inputBlocked,
                viewOnlyLocked = host.inputBlocked || stats.inputBlocked,
                onViewOnly = { viewOnly = it; HostPrefs.setViewOnly(context, host.id, it); Native.streamViewOnly(it) },
                modifier = Modifier.align(Alignment.TopEnd).padding(top = 52.dp, end = 8.dp),
            )
        }
        Row(Modifier.align(Alignment.TopEnd).padding(8.dp), horizontalArrangement = Arrangement.spacedBy(4.dp)) {
            SmallButton(Icons.Outlined.Tune) { showMenu = !showMenu }
            SmallButton(Icons.Outlined.QueryStats) { showStats = !showStats }
            SmallButton(Icons.Outlined.Close, onExit)
        }
    }
}

/** What the tablet asks for: receive cap, frame rate, bitrate. */
private data class Wanted(val width: Int, val height: Int, val fps: Int, val bitrateKbps: Int)

private fun wanted(d: StreamDevice, scale: Int, fpsCap: Int, bitrate: Int): Wanted {
    val w = (d.width * scale / 100) and 1.inv()
    val h = (d.height * scale / 100) and 1.inv()
    val fps = if (fpsCap > 0) fpsCap else d.maxFps
    return Wanted(w, h, fps, if (bitrate > 0) bitrate else StreamDevice.defaultBitrateKbps(w, h, fps))
}

private val SCALES = listOf(100, 75, 50)
private val BITRATES = listOf(0, 20_000, 40_000, 60_000, 80_000, 100_000, 150_000, 200_000, 300_000, 500_000)

/** Resolution / frame rate / bitrate, applied without reconnecting (protocol §5.4). */
@Composable
private fun StreamMenu(
    d: StreamDevice, scale: Int, fpsCap: Int, bitrate: Int, now: Wanted,
    onScale: (Int) -> Unit, onFps: (Int) -> Unit, onBitrate: (Int) -> Unit,
    viewOnly: Boolean, viewOnlyLocked: Boolean, onViewOnly: (Boolean) -> Unit, modifier: Modifier,
) {
    Column(
        modifier.widthIn(max = 420.dp).clip(RoundedCornerShape(16.dp)).background(Color(0xE6202020)).padding(16.dp),
        verticalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        MenuRow(stringResource(R.string.stream_menu_resolution)) {
            SCALES.forEach { v ->
                val label = if (v == 100) stringResource(R.string.stream_menu_native) else "$v%"
                Chip("$label · ${(d.width * v / 100) and 1.inv()}×${(d.height * v / 100) and 1.inv()}", v == scale) { onScale(v) }
            }
        }
        MenuRow(stringResource(R.string.stream_menu_fps)) {
            d.refreshRates.filter { it >= 30 }.forEach { v -> Chip("$v", (if (fpsCap > 0) fpsCap else d.maxFps) == v) { onFps(if (v == d.maxFps) 0 else v) } }
        }
        MenuRow(stringResource(R.string.stream_menu_bitrate)) {
            BITRATES.forEach { v ->
                val label = if (v == 0) stringResource(R.string.stream_menu_auto, now.bitrateKbps.takeIf { bitrate == 0 }?.let { it / 1000 } ?: StreamDevice.defaultBitrateKbps(now.width, now.height, now.fps) / 1000) else "${v / 1000}"
                Chip(label, v == bitrate) { onBitrate(v) }
            }
        }
        // Above ~100 Mbps big frames start overflowing typical Wi-Fi routers (2026-12-03 tests).
        if (now.bitrateKbps > RECOMMENDED_MAX_KBPS) {
            Text(stringResource(R.string.stream_menu_bitrate_high), color = Color.White.copy(alpha = 0.6f), fontSize = 11.sp)
        }
        Row(verticalAlignment = Alignment.CenterVertically) {
            Column(Modifier.weight(1f)) {
                Text(stringResource(R.string.host_view_only), color = Color.White, fontSize = 14.sp)
                if (viewOnlyLocked) Text(stringResource(R.string.host_view_only_locked), color = Color.White.copy(alpha = 0.6f), fontSize = 11.sp)
            }
            androidx.compose.material3.Switch(checked = viewOnly, enabled = !viewOnlyLocked, onCheckedChange = onViewOnly)
        }
    }
}

private const val RECOMMENDED_MAX_KBPS = 100_000

@OptIn(androidx.compose.foundation.layout.ExperimentalLayoutApi::class)
@Composable
private fun MenuRow(title: String, content: @Composable () -> Unit) {
    Column(verticalArrangement = Arrangement.spacedBy(6.dp)) {
        Text(title, color = Color.White.copy(alpha = 0.7f), fontSize = 12.sp)
        androidx.compose.foundation.layout.FlowRow(horizontalArrangement = Arrangement.spacedBy(6.dp), verticalArrangement = Arrangement.spacedBy(6.dp)) { content() }
    }
}

@Composable
private fun Chip(label: String, selected: Boolean, onClick: () -> Unit) {
    androidx.compose.material3.FilterChip(
        selected = selected,
        onClick = onClick,
        label = { Text(label, fontSize = 13.sp) },
        colors = androidx.compose.material3.FilterChipDefaults.filterChipColors(
            labelColor = Color.White,
            selectedContainerColor = androidx.compose.material3.MaterialTheme.colorScheme.primary,
            selectedLabelColor = androidx.compose.material3.MaterialTheme.colorScheme.onPrimary,
        ),
    )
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

/** Detailed statistics (design §9.8). */
@Composable
private fun StatsPanel(s: StreamStats, wifi: WifiLink?, modifier: Modifier) {
    val lines = buildList {
        add("${s.width}×${s.height} · ${s.fps} fps · ${s.codec.uppercase()} · ${s.bitrateKbps / 1000} Mbps")
        if (s.idle) add(stringResource(R.string.stream_stats_idle))
        else add(stringResource(R.string.stream_stats_rates, "%.1f".format(s.receivedFps), "%.1f".format(s.renderedFps), "%.1f".format(s.mbps)))
        add(stringResource(R.string.stream_stats_latency, "%.1f".format(s.hostLatencyMs), "%.1f".format(s.decodeLatencyMs)))
        add(stringResource(R.string.stream_stats_loss, s.lostFrames, s.skippedFrames, s.recoveredShards))
        add(wifi?.let { "Wi-Fi ${it.band} · ${it.linkMbps} Mbps · ${it.rssi} dBm" } ?: "Wi-Fi —")
    }
    Column(modifier.clip(RoundedCornerShape(10.dp)).background(Color.Black.copy(alpha = 0.55f)).padding(horizontal = 12.dp, vertical = 8.dp)) {
        lines.forEach { Text(it, color = Color.White, fontSize = 12.sp, fontFamily = FontFamily.Monospace) }
    }
}
