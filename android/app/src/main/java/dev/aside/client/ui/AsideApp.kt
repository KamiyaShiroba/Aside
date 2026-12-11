package dev.aside.client.ui

import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.padding
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.outlined.Computer
import androidx.compose.material.icons.outlined.Settings
import androidx.compose.material3.Badge
import androidx.compose.material3.BadgedBox
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.NavigationBar
import androidx.compose.material3.NavigationBarItem
import androidx.compose.material3.NavigationBarItemDefaults
import androidx.compose.material3.Scaffold
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.unit.dp
import dev.aside.client.R
import dev.aside.client.UpdateChecker
import dev.aside.client.UpdateInfo
import dev.aside.client.rememberDiscoveredHosts
import android.widget.Toast
import androidx.compose.ui.platform.LocalContext

private enum class Tab(val label: Int, val icon: ImageVector) {
    Computers(R.string.nav_computers, Icons.Outlined.Computer),
    Settings(R.string.nav_settings, Icons.Outlined.Settings),
}

/** Bottom navigation (computers / settings), same in portrait and landscape. */
@Composable
fun AsideApp() {
    var tab by rememberSaveable { mutableStateOf(Tab.Computers) }
    var pairing by rememberSaveable { mutableStateOf(false) }
    // Host being streamed (full screen while set).
    var streaming by remember { mutableStateOf<dev.aside.client.DiscoveredHost?>(null) }
    val context = LocalContext.current
    val lan = rememberLocalNetworkPermission()
    // Discovery runs for the whole app (list and pairing screen share it) once allowed.
    val hosts = if (lan.allowed) rememberDiscoveredHosts() else emptyList()
    val pairedMsg = stringResource(R.string.pair_done, "%s")
    var updateInfo by remember { mutableStateOf<UpdateInfo?>(null) }
    var updateDismissed by rememberSaveable { mutableStateOf<String?>(null) }

    LaunchedEffect(Unit) {
        updateInfo = UpdateChecker.checkIfDue(context)
    }

    streaming?.let { h ->
        StreamScreen(h, onExit = { streaming = null })
        return
    }
    if (pairing) {
        PairScreen(hosts) { name ->
            pairing = false
            if (name != null) Toast.makeText(context, pairedMsg.format(name), Toast.LENGTH_SHORT).show()
        }
        return
    }
    Scaffold(
        containerColor = MaterialTheme.colorScheme.background,
        bottomBar = {
            NavigationBar(containerColor = MaterialTheme.colorScheme.surfaceContainer, tonalElevation = 0.dp) {
                Tab.entries.forEach { t ->
                    NavigationBarItem(
                        selected = tab == t,
                        onClick = { tab = t },
                        icon = {
                            if (t == Tab.Settings && updateInfo != null) {
                                BadgedBox(badge = { Badge(containerColor = MaterialTheme.colorScheme.primary) }) {
                                    Icon(t.icon, contentDescription = null)
                                }
                            } else {
                                Icon(t.icon, contentDescription = null)
                            }
                        },
                        label = { Text(stringResource(t.label)) },
                        colors = NavigationBarItemDefaults.colors(
                            selectedIconColor = MaterialTheme.colorScheme.primary,
                            selectedTextColor = MaterialTheme.colorScheme.primary,
                            // No pill behind the selected item; colour alone marks it.
                            indicatorColor = Color.Transparent,
                        ),
                    )
                }
            }
        },
    ) { padding ->
        Box(Modifier.fillMaxSize().padding(padding)) {
            when (tab) {
                Tab.Computers -> ComputersScreen(
                    hosts = hosts,
                    lan = lan,
                    update = updateInfo?.takeIf { it.version != updateDismissed },
                    onDismissUpdate = { updateInfo?.let { updateDismissed = it.version } },
                    onAdd = { pairing = true },
                    onConnect = { streaming = it },
                )
                Tab.Settings -> SettingsScreen(
                    update = updateInfo,
                    onUpdateChange = { updateInfo = it },
                )
            }
        }
    }
}

