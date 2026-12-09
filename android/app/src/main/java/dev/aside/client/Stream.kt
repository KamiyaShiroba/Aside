package dev.aside.client

import android.app.Activity
import android.media.MediaCodecList
import android.os.Build
import org.json.JSONObject
import kotlin.math.max
import kotlin.math.min
import kotlin.math.roundToInt

/** Stream state polled from the core (aside-client stream::StreamStats). */
data class StreamStats(
    val state: String = "connecting",
    val error: String? = null,
    val message: String? = null,
    val width: Int = 0,
    val height: Int = 0,
    val fps: Int = 0,
    val codec: String = "",
    val bitDepth: Int = 8,
    val bitrateKbps: Int = 0,
    val receivedFps: Float = 0f,
    val renderedFps: Float = 0f,
    val mbps: Float = 0f,
    val lostFrames: Long = 0,
    val recoveredShards: Long = 0,
    val skippedFrames: Long = 0,
    val hostLatencyMs: Float = 0f,
    val decodeLatencyMs: Float = 0f,
    val idle: Boolean = false,
    val stalled: Boolean = false,
    val reconnecting: Boolean = false,
    val inputBlocked: Boolean = false,
    /** Over USB tethering; the USB speed the PC reads (Mbps, 0 unknown) and the tablet's best. */
    val usb: Boolean = false,
    val usbMbps: Int = 0,
    val usbCapableMbps: Int = 0,
    /** The PC is on Wi-Fi too (M4.4 reminder). */
    val hostWifi: Boolean = false,
    /** Bitrate adaptation (M4.3): on, the user's bitrate (ceiling), connection quality. */
    val adaptive: Boolean = true,
    val targetKbps: Int = 0,
    /** good | reduced | poor */
    val quality: String = "good",
    val rttMs: Float = 0f,
    val queueMs: Float = 0f,
    /** Bumps each time adaptation lowers the bitrate; why: loss | delay. */
    val adaptSerial: Int = 0,
    val adaptReason: String? = null,
    /** What the last step down changed (bitrate | fps | resolution) and its value. */
    val adaptKind: String? = null,
    val adaptValue: Int = 0,
    val design: Boolean = false,
) {
    /** "USB 2.0 · 480 Mbps", "USB 3 · 5 Gbps", or "USB". */
    val usbLabel: String get() = when {
        usbMbps >= 1000 -> "USB 3 · ${usbMbps / 1000} Gbps"
        usbMbps == 480 -> "USB 2.0 · 480 Mbps"
        usbMbps > 0 -> "USB · $usbMbps Mbps"
        else -> "USB"
    }
}

fun parseStreamStats(json: String): StreamStats = runCatching {
    val o = JSONObject(json)
    if (!o.has("state")) return@runCatching StreamStats()
    StreamStats(
        state = o.optString("state"),
        error = if (o.isNull("error")) null else o.optString("error"),
        message = if (o.isNull("message")) null else o.optString("message"),
        width = o.optInt("width"),
        height = o.optInt("height"),
        fps = o.optInt("fps"),
        codec = o.optString("codec"),
        bitDepth = o.optInt("bitDepth", 8),
        bitrateKbps = o.optInt("bitrateKbps"),
        receivedFps = o.optDouble("receivedFps").toFloat(),
        renderedFps = o.optDouble("renderedFps").toFloat(),
        mbps = o.optDouble("mbps").toFloat(),
        lostFrames = o.optLong("lostFrames"),
        recoveredShards = o.optLong("recoveredShards"),
        skippedFrames = o.optLong("skippedFrames"),
        hostLatencyMs = o.optDouble("hostLatencyMs").toFloat(),
        decodeLatencyMs = o.optDouble("decodeLatencyMs").toFloat(),
        idle = o.optBoolean("idle"),
        stalled = o.optBoolean("stalled"),
        reconnecting = o.optBoolean("reconnecting"),
        inputBlocked = o.optBoolean("inputBlocked"),
        usb = o.optBoolean("usb"),
        usbMbps = o.optInt("usbMbps"),
        usbCapableMbps = o.optInt("usbCapableMbps"),
        hostWifi = o.optBoolean("hostWifi"),
        adaptive = o.optBoolean("adaptive", true),
        targetKbps = o.optInt("targetKbps"),
        quality = o.optString("quality", "good"),
        rttMs = o.optDouble("rttMs").toFloat(),
        queueMs = o.optDouble("queueMs").toFloat(),
        adaptSerial = o.optInt("adaptSerial"),
        adaptReason = if (o.isNull("adaptReason")) null else o.optString("adaptReason"),
        adaptKind = if (o.isNull("adaptKind")) null else o.optString("adaptKind"),
        adaptValue = o.optInt("adaptValue"),
        design = o.optBoolean("design"),
    )
}.getOrDefault(StreamStats())

/**
 * What this tablet can receive: native screen size, refresh rates, hardware decoders.
 * [hdr]: screen luminance (max, max average, min nits) when it shows HDR10 and a hardware HEVC
 * decoder does Main10 HDR10; null otherwise.
 */
data class StreamDevice(val width: Int, val height: Int, val refreshRates: List<Int>, val codecs: List<String>, val main10: Boolean = false, val hdr: FloatArray? = null) {
    val maxFps get() = refreshRates.maxOrNull() ?: 60

    companion object {
        fun of(activity: Activity): StreamDevice {
            val display = activity.display ?: activity.windowManager.defaultDisplay
            val mode = display.mode
            val (pw, ph) = mode.physicalWidth to mode.physicalHeight
            // Match the current orientation (the window is wider than tall in landscape).
            val bounds = activity.windowManager.currentWindowMetrics.bounds
            val landscape = bounds.width() >= bounds.height()
            val (w, h) = if (landscape) max(pw, ph) to min(pw, ph) else min(pw, ph) to max(pw, ph)
            val rates = display.supportedModes
                .filter { it.physicalWidth == pw && it.physicalHeight == ph }
                .map { it.refreshRate.roundToInt() }
                .distinct()
                .sorted()
            return StreamDevice(w, h, rates.ifEmpty { listOf(display.refreshRate.roundToInt()) }, hardwareCodecs(), hevcProfile(android.media.MediaCodecInfo.CodecProfileLevel.HEVCProfileMain10), hdr10(display))
        }

        @Suppress("DEPRECATION")
        private fun hdr10(display: android.view.Display): FloatArray? {
            val caps = display.hdrCapabilities ?: return null
            val types = caps.supportedHdrTypes.toList() + (if (Build.VERSION.SDK_INT >= 34) display.mode.supportedHdrTypes.toList() else emptyList())
            if (android.view.Display.HdrCapabilities.HDR_TYPE_HDR10 !in types) return null
            if (!hevcProfile(android.media.MediaCodecInfo.CodecProfileLevel.HEVCProfileMain10HDR10)) return null
            return floatArrayOf(caps.desiredMaxLuminance, caps.desiredMaxAverageLuminance, caps.desiredMinLuminance)
        }

        /** Hardware decoders, preferred first: HEVC (better quality per bit), then H.264. */
        private fun hardwareCodecs(): List<String> {
            val infos = MediaCodecList(MediaCodecList.REGULAR_CODECS).codecInfos.filter { !it.isEncoder }
            fun has(mime: String) = infos.any { info ->
                info.supportedTypes.any { it.equals(mime, ignoreCase = true) } &&
                    (Build.VERSION.SDK_INT < 29 || info.isHardwareAccelerated)
            }
            return buildList {
                if (has("video/hevc")) add("hevc")
                if (has("video/avc")) add("h264")
            }.ifEmpty { listOf("h264") }
        }

        /** A hardware HEVC decoder that does [profile] (Main10 = 10-bit, Main10HDR10 = HDR10). */
        private fun hevcProfile(profile: Int): Boolean = MediaCodecList(MediaCodecList.REGULAR_CODECS).codecInfos.any { info ->
            !info.isEncoder && (Build.VERSION.SDK_INT < 29 || info.isHardwareAccelerated) &&
                info.supportedTypes.any { it.equals("video/hevc", ignoreCase = true) } &&
                runCatching { info.getCapabilitiesForType("video/hevc").profileLevels.any { it.profile == profile } }.getOrDefault(false)
        }

        /** Default bitrate: ~0.1 bit per pixel at 60 fps, a bit more for higher rates. */
        fun defaultBitrateKbps(w: Int, h: Int, fps: Int): Int {
            val base = w.toLong() * h * min(fps, 60) * 0.1 / 1000
            val boost = if (fps > 60) 1.3 else 1.0
            return (base * boost).toInt().coerceIn(8_000, 150_000)
        }
    }
}

/** The Wi-Fi link the stream runs over (band matters: 2.4 GHz is slow and shared with Bluetooth). */
data class WifiLink(val frequencyMhz: Int, val linkMbps: Int, val rssi: Int) {
    val is24GHz get() = frequencyMhz in 2400..2500
    val band get() = when (frequencyMhz) {
        in 2400..2500 -> "2.4 GHz"
        in 4900..5900 -> "5 GHz"
        in 5925..7125 -> "6 GHz"
        else -> "?"
    }

    companion object {
        /** Current Wi-Fi link, or null when not on Wi-Fi (e.g. USB tethering). */
        fun current(context: android.content.Context): WifiLink? {
            val cm = context.getSystemService(android.net.ConnectivityManager::class.java) ?: return null
            val caps = cm.getNetworkCapabilities(cm.activeNetwork) ?: return null
            if (!caps.hasTransport(android.net.NetworkCapabilities.TRANSPORT_WIFI)) return null
            val info = (if (Build.VERSION.SDK_INT >= 29) caps.transportInfo as? android.net.wifi.WifiInfo else null)
                ?: @Suppress("DEPRECATION") (context.applicationContext.getSystemService(android.content.Context.WIFI_SERVICE) as android.net.wifi.WifiManager).connectionInfo
                ?: return null
            return WifiLink(info.frequency, info.linkSpeed, info.rssi)
        }
    }
}
