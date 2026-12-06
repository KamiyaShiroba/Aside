package dev.aside.client

import android.content.ActivityNotFoundException
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.os.BatteryManager
import android.os.Build
import android.provider.Settings
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.platform.LocalContext
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.delay
import kotlinx.coroutines.withContext
import java.net.Inet4Address
import java.net.NetworkInterface

/**
 * USB tethering (design §6, M4.1): Android doesn't let apps switch it on, so the app notices a
 * cable to a computer and sends the user to the system's tethering page.
 */
data class UsbTether(
    /** A data cable to a computer is plugged in. */
    val cable: Boolean = false,
    /** USB tethering is on (rndis0 / ncm0 / usb0 has an address). */
    val tethering: Boolean = false,
) {
    companion object {
        /** Android's USB tethering interfaces (aside-client net::is_usb_iface). */
        fun isUsbIface(name: String) = name.startsWith("rndis") || name.startsWith("ncm") || name.startsWith("usb")

        fun current(context: Context): UsbTether = UsbTether(cable = cable(context), tethering = tethering())

        private fun sticky(context: Context, action: String): Intent? = runCatching {
            if (Build.VERSION.SDK_INT >= 33) context.registerReceiver(null, IntentFilter(action), Context.RECEIVER_NOT_EXPORTED)
            else context.registerReceiver(null, IntentFilter(action))
        }.getOrNull()

        private fun cable(context: Context): Boolean {
            // USB_STATE (sticky, sent by the system): "connected" = a USB host is on the other end.
            val usb = sticky(context, "android.hardware.usb.action.USB_STATE")
            if (usb?.getBooleanExtra("connected", false) == true) return true
            // Fallback: charging from a computer's USB port.
            val battery = sticky(context, Intent.ACTION_BATTERY_CHANGED)
            return battery?.getIntExtra(BatteryManager.EXTRA_PLUGGED, 0) == BatteryManager.BATTERY_PLUGGED_USB
        }

        private fun tethering(): Boolean = runCatching {
            NetworkInterface.getNetworkInterfaces()?.toList().orEmpty().any { i ->
                isUsbIface(i.name) && i.isUp && i.inetAddresses.toList().any { it is Inet4Address }
            }
        }.getOrDefault(false)

        /** The system's tethering page; falls back to the network settings. */
        fun openSettings(context: Context) {
            val tries = listOf(
                Intent().setClassName("com.android.settings", "com.android.settings.Settings\$TetherSettingsActivity"),
                Intent().setClassName("com.android.settings", "com.android.settings.TetherSettings"),
                Intent(Settings.ACTION_WIRELESS_SETTINGS),
                Intent(Settings.ACTION_SETTINGS),
            )
            for (i in tries) {
                try {
                    context.startActivity(i.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK))
                    return
                } catch (_: ActivityNotFoundException) {
                } catch (_: SecurityException) {
                }
            }
        }
    }
}

/** Cable and tethering state, checked every 2 seconds while the caller is on screen. */
@Composable
fun rememberUsbTether(): UsbTether {
    val context = LocalContext.current
    var state by remember { mutableStateOf(UsbTether()) }
    LaunchedEffect(Unit) {
        while (true) {
            state = withContext(Dispatchers.Default) { UsbTether.current(context.applicationContext) }
            delay(2000)
        }
    }
    return state
}
