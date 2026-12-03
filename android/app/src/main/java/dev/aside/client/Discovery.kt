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
    val proto: Int,
    val error: String?,
)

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
            proto = o.optInt("proto"),
            error = if (o.isNull("error")) null else o.optString("error"),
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
