package dev.aside.client

import android.content.Context
import android.net.wifi.WifiManager
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.platform.LocalContext
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.delay
import kotlinx.coroutines.withContext
import org.json.JSONArray

/** A host seen on the network (mirrors aside-client hosts::HostView). */
data class DiscoveredHost(
    val id: String,
    val name: String,
    val addr: String,
    val port: Int,
    val status: String,
    val paired: Boolean,
    val trusted: Boolean,
    /** The PC blocks input from this tablet ("Block input"); view-only is locked on. */
    val inputBlocked: Boolean,
    val proto: Int,
    val error: String?,
    val online: Boolean,
    val known: Boolean,
    /** Reached over USB tethering. */
    val usb: Boolean = false,
)

/** Per-PC choices made on this tablet. */
object HostPrefs {
    private fun prefs(context: Context) = context.getSharedPreferences("hosts", Context.MODE_PRIVATE)

    /** Only watch this PC: touch, pen and keyboard are not sent. */
    fun viewOnly(context: Context, id: String) = prefs(context).getBoolean("viewOnly:$id", false)
    fun setViewOnly(context: Context, id: String, on: Boolean) = prefs(context).edit().putBoolean("viewOnly:$id", on).apply()

    /** Receive resolution as a percentage of the tablet's native size (100, 75, 50). */
    fun scale(context: Context, id: String) = prefs(context).getInt("scale:$id", 100)
    fun setScale(context: Context, id: String, v: Int) = prefs(context).edit().putInt("scale:$id", v).apply()

    /** Frame-rate cap; 0 = the tablet's highest refresh rate. */
    fun fps(context: Context, id: String) = prefs(context).getInt("fps:$id", 0)
    fun setFps(context: Context, id: String, v: Int) = prefs(context).edit().putInt("fps:$id", v).apply()

    /** Bitrate in kbps for Wi-Fi or USB tethering; 0 = automatic. */
    fun bitrate(context: Context, id: String, usb: Boolean) = prefs(context).getInt(bitrateKey(id, usb), 0)
    fun setBitrate(context: Context, id: String, usb: Boolean, v: Int) = prefs(context).edit().putInt(bitrateKey(id, usb), v).apply()
    private fun bitrateKey(id: String, usb: Boolean) = if (usb) "bitrateUsb:$id" else "bitrate:$id"

    /** 10-bit colour (HEVC Main10) when the tablet decodes it; on by default (design §8.1). */
    fun tenBit(context: Context, id: String) = prefs(context).getBoolean("tenBit:$id", true)
    fun setTenBit(context: Context, id: String, v: Boolean) = prefs(context).edit().putBoolean("tenBit:$id", v).apply()
    /** Bitrate mode per link: custom slider (true) or presets; and each side's last value. */
    private fun link(usb: Boolean) = if (usb) "Usb" else ""
    fun bitrateCustom(context: Context, id: String, usb: Boolean) =
        prefs(context).getBoolean("bitrateCustom${link(usb)}:$id", bitrate(context, id, usb).let { it > 0 && it !in listOf(20_000, 30_000, 50_000, 60_000, 100_000, 150_000) })
    fun setBitrateCustom(context: Context, id: String, usb: Boolean, v: Boolean) = prefs(context).edit().putBoolean("bitrateCustom${link(usb)}:$id", v).apply()
    fun presetKbps(context: Context, id: String, usb: Boolean) = prefs(context).getInt("bitratePreset${link(usb)}:$id", 0)
    fun setPresetKbps(context: Context, id: String, usb: Boolean, v: Int) = prefs(context).edit().putInt("bitratePreset${link(usb)}:$id", v).apply()
    fun customKbps(context: Context, id: String, usb: Boolean) = prefs(context).getInt("bitrateCustomKbps${link(usb)}:$id", 0)
    fun setCustomKbps(context: Context, id: String, usb: Boolean, v: Int) = prefs(context).edit().putInt("bitrateCustomKbps${link(usb)}:$id", v).apply()
    /** Design mode (design §8.1): higher auto bitrate, 10-bit, frame rate goes first. */
    fun design(context: Context, id: String) = prefs(context).getBoolean("design:$id", false)
    fun setDesign(context: Context, id: String, v: Boolean) = prefs(context).edit().putBoolean("design:$id", v).apply()
    /** Bitrate adaptation (M4.3); off = the bitrate stays as set. */
    fun adaptive(context: Context, id: String) = prefs(context).getBoolean("adaptive:$id", true)
    fun setAdaptive(context: Context, id: String, v: Boolean) = prefs(context).edit().putBoolean("adaptive:$id", v).apply()
}

/** Result of a pairing attempt (aside-client pair::PairResult). */
data class PairResult(val ok: Boolean, val name: String?, val error: String?, val left: Int?)

fun parsePairResult(json: String): PairResult = runCatching {
    val o = org.json.JSONObject(json)
    PairResult(
        ok = o.optBoolean("ok"),
        name = if (o.isNull("name")) null else o.optString("name"),
        error = if (o.isNull("error")) null else o.optString("error"),
        left = if (o.isNull("left")) null else o.optInt("left"),
    )
}.getOrElse { PairResult(false, null, "failed", null) }

private fun parseHosts(json: String): List<DiscoveredHost> {
    val a = JSONArray(json)
    return List(a.length()) { i ->
        val o = a.getJSONObject(i)
        DiscoveredHost(
            id = o.optString("id"),
            name = o.optString("name"),
            addr = o.optString("addr"),
            port = o.optInt("port"),
            status = o.optString("status"),
            paired = o.optBoolean("paired"),
            trusted = o.optBoolean("trusted"),
            inputBlocked = o.optBoolean("inputBlocked"),
            proto = o.optInt("proto"),
            error = if (o.isNull("error")) null else o.optString("error"),
            online = o.optBoolean("online", true),
            known = o.optBoolean("known"),
            usb = o.optBoolean("usb"),
        )
    }
}

/**
 * Discovers hosts while the calling screen is on screen: holds a MulticastLock (Wi-Fi drops
 * multicast otherwise), runs the core's mDNS browser and refreshes the list once a second.
 */
@Composable
fun rememberDiscoveredHosts(): List<DiscoveredHost> {
    val context = LocalContext.current
    var hosts by remember { mutableStateOf(emptyList<DiscoveredHost>()) }

    DisposableEffect(Unit) {
        val wifi = context.applicationContext.getSystemService(Context.WIFI_SERVICE) as WifiManager
        val lock = wifi.createMulticastLock("aside-discovery").apply { setReferenceCounted(false); acquire() }
        Native.start(context)
        Native.discoveryStart()
        onDispose {
            Native.discoveryStop()
            lock.release()
        }
    }
    LaunchedEffect(Unit) {
        while (true) {
            hosts = withContext(Dispatchers.Default) { runCatching { parseHosts(Native.hosts()) }.getOrDefault(emptyList()) }
            delay(1000)
        }
    }
    return hosts
}
