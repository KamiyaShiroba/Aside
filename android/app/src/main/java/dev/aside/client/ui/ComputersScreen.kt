package dev.aside.client.ui

import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.LazyListScope
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.outlined.KeyboardArrowRight
import androidx.compose.material.icons.outlined.Add
import androidx.compose.material.icons.outlined.DesktopWindows
import androidx.compose.material.icons.outlined.KeyboardArrowUp
import androidx.compose.material.icons.outlined.MoreVert
import androidx.compose.material3.IconButton
import androidx.compose.material3.FilledTonalButton
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.rotate
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import dev.aside.client.DiscoveredHost
import dev.aside.client.R
import dev.aside.client.UsbTether
import dev.aside.client.rememberUsbTether
import androidx.compose.material.icons.outlined.SystemUpdate
import androidx.compose.material.icons.outlined.Usb
import androidx.compose.material3.Button
import dev.aside.client.Native
import dev.aside.client.UpdateChecker
import dev.aside.client.UpdateInfo
import android.widget.Toast
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.TextButton
import androidx.compose.runtime.remember
import androidx.compose.ui.platform.LocalContext
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Switch
import androidx.compose.material3.pulltorefresh.PullToRefreshBox
import androidx.compose.runtime.rememberCoroutineScope
import dev.aside.client.HostPrefs
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext

enum class ComputerState { Connecting, Ready, Unreachable, NeedsUpdate, CertChanged, UnpairedByHost, Offline }

/** A PC running Aside: online ones from discovery, offline ones from this tablet's paired list. */
data class Computer(val host: DiscoveredHost, val state: ComputerState) {
    val id get() = host.id.ifEmpty { host.name }
    val name get() = host.name
    val online get() = host.online
    val paired get() = host.paired
}

private fun DiscoveredHost.toComputer() = Computer(
    this,
    when {
        !online -> ComputerState.Offline
        error == "certificateChanged" -> ComputerState.CertChanged
        error == "unpairedByHost" -> ComputerState.UnpairedByHost
        proto != 1 -> ComputerState.NeedsUpdate
        status == "ready" -> ComputerState.Ready
        status == "probing" -> ComputerState.Connecting
        else -> ComputerState.Unreachable
    },
)

/** Content width cap so cards don't stretch across a landscape tablet. */
private val MaxContentWidth = 1040.dp

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun ComputersScreen(
    hosts: List<DiscoveredHost>,
    lan: LocalNetworkPermission,
    update: UpdateInfo? = null,
    onDismissUpdate: () -> Unit = {},
    onAdd: () -> Unit,
    onConnect: (DiscoveredHost) -> Unit,
) {
    val context = LocalContext.current
    var codeFor by remember { mutableStateOf<DiscoveredHost?>(null) }
    var forget by remember { mutableStateOf<Computer?>(null) }
    var details by remember { mutableStateOf<String?>(null) }
    var refreshing by remember { mutableStateOf(false) }
    val scope = rememberCoroutineScope()
    var onlineOpen by rememberSaveable { mutableStateOf(true) }
    var offlineOpen by rememberSaveable { mutableStateOf(true) }
    val computers = hosts.map { it.toComputer() }
    val online = computers.filter { it.online }
    val offline = computers.filter { !it.online }
    val onlineTitle = stringResource(R.string.computers_online, online.size)
    val offlineTitle = stringResource(R.string.computers_offline, offline.size)
    val pairedMsg = stringResource(R.string.pair_done, "%s")
    val tether = rememberUsbTether()
    // "Not now" holds until the cable comes out.
    var tetherDismissed by remember(tether.cable) { mutableStateOf(false) }

    val onCard: (Computer) -> Unit = { c ->
        when {
            c.state == ComputerState.Ready && c.paired -> onConnect(c.host)
            !c.online -> details = c.id
            c.state == ComputerState.Ready || c.state == ComputerState.CertChanged || c.state == ComputerState.UnpairedByHost -> codeFor = c.host
            else -> {}
        }
    }

    PullToRefreshBox(
        isRefreshing = refreshing,
        onRefresh = {
            refreshing = true
            scope.launch {
                withContext(Dispatchers.IO) { Native.refresh() }
                // The list polls once a second; let it catch up before the spinner goes.
                delay(1000)
                refreshing = false
            }
        },
        modifier = Modifier.fillMaxSize(),
        contentAlignment = Alignment.TopCenter,
    ) {
        LazyColumn(
            modifier = Modifier.widthIn(max = MaxContentWidth).fillMaxWidth(),
            contentPadding = PaddingValues(start = 24.dp, end = 24.dp, top = 28.dp, bottom = 24.dp),
            verticalArrangement = Arrangement.spacedBy(12.dp),
        ) {
            item {
                Row(Modifier.fillMaxWidth().padding(bottom = 8.dp), verticalAlignment = Alignment.CenterVertically) {
                    Text(stringResource(R.string.computers_title), fontSize = 30.sp, fontWeight = FontWeight.Bold, modifier = Modifier.weight(1f))
                    FilledTonalButton(onClick = onAdd) {
                        Icon(Icons.Outlined.Add, contentDescription = null, modifier = Modifier.size(18.dp))
                        Spacer(Modifier.width(6.dp))
                        Text(stringResource(R.string.computers_add))
                    }
                }
            }
            if (update != null) {
                item(key = "app-update") { UpdateCard(update, onLater = onDismissUpdate) }
            }
            if (!lan.allowed) {
                item { LocalNetworkCard(lan) }
            } else if (online.isEmpty()) {
                item { EmptyState() }
            }
            if (lan.allowed && tether.cable && !tether.tethering && !tetherDismissed) {
                item(key = "usb-tether") { UsbTetherCard(onLater = { tetherDismissed = true }) }
            }
            val onMore: (Computer) -> Unit = { details = it.id }
            group("online", onlineTitle, online, onlineOpen, onCard, onMore) { onlineOpen = !onlineOpen }
            group("offline", offlineTitle, offline, offlineOpen, onCard, onMore) { offlineOpen = !offlineOpen }
        }
    }

    codeFor?.let { h ->
        CodePairDialog(h, onDismiss = { codeFor = null }, onPaired = { name ->
            codeFor = null
            Toast.makeText(context, pairedMsg.format(name), Toast.LENGTH_SHORT).show()
        })
    }
    // Looked up by id so the dialog follows live changes (e.g. "Block input" switched on the PC).
    details?.let { id -> computers.find { it.id == id } }?.let { c ->
        HostDialog(c, onDismiss = { details = null }, onForget = { details = null; forget = c })
    }
    forget?.let { c ->
        AlertDialog(
            onDismissRequest = { forget = null },
            text = { Text(stringResource(R.string.computers_forget_confirm, c.name)) },
            confirmButton = { TextButton(onClick = { Native.forget(c.id); forget = null }) { Text(stringResource(R.string.computers_forget)) } },
            dismissButton = { TextButton(onClick = { forget = null }) { Text(stringResource(R.string.pair_cancel)) } },
        )
    }
}

/** A newer release is available on GitHub Releases: link out to the release page. */
@Composable
private fun UpdateCard(info: UpdateInfo, onLater: () -> Unit) {
    val context = LocalContext.current
    Surface(shape = RoundedCornerShape(16.dp), color = MaterialTheme.colorScheme.surface, modifier = Modifier.fillMaxWidth()) {
        Row(Modifier.padding(horizontal = 20.dp, vertical = 16.dp), verticalAlignment = Alignment.CenterVertically) {
            Icon(Icons.Outlined.SystemUpdate, contentDescription = null, tint = MaterialTheme.colorScheme.primary, modifier = Modifier.size(32.dp))
            Spacer(Modifier.width(16.dp))
            Column(Modifier.weight(1f)) {
                Text(stringResource(R.string.update_available_title, info.version), fontSize = 16.sp, fontWeight = FontWeight.Medium)
                Spacer(Modifier.height(4.dp))
                Text(
                    info.notes.ifEmpty { stringResource(R.string.update_available_body) },
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                    fontSize = 13.sp,
                    maxLines = 3,
                    overflow = TextOverflow.Ellipsis,
                )
            }
            Spacer(Modifier.width(12.dp))
            TextButton(onClick = onLater) { Text(stringResource(R.string.update_later)) }
            Button(onClick = { UpdateChecker.openReleasePage(context, info.pageUrl) }) { Text(stringResource(R.string.update_open)) }
        }
    }
}

/** A cable to a computer is in but USB tethering is off: offer the system's tethering page. */
@Composable
private fun UsbTetherCard(onLater: () -> Unit) {
    val context = LocalContext.current
    Surface(shape = RoundedCornerShape(16.dp), color = MaterialTheme.colorScheme.surface, modifier = Modifier.fillMaxWidth()) {
        Row(Modifier.padding(horizontal = 20.dp, vertical = 16.dp), verticalAlignment = Alignment.CenterVertically) {
            Icon(Icons.Outlined.Usb, contentDescription = null, tint = MaterialTheme.colorScheme.primary, modifier = Modifier.size(32.dp))
            Spacer(Modifier.width(16.dp))
            Column(Modifier.weight(1f)) {
                Text(stringResource(R.string.usb_cable_title), fontSize = 16.sp, fontWeight = FontWeight.Medium)
                Spacer(Modifier.height(4.dp))
                Text(stringResource(R.string.usb_cable_body), color = MaterialTheme.colorScheme.onSurfaceVariant, fontSize = 13.sp)
            }
            Spacer(Modifier.width(12.dp))
            TextButton(onClick = onLater) { Text(stringResource(R.string.usb_cable_later)) }
            Button(onClick = { UsbTether.openSettings(context) }) { Text(stringResource(R.string.usb_cable_open)) }
        }
    }
}

/** A paired PC: this tablet's settings for it, and "Remove". */
@Composable
private fun HostDialog(c: Computer, onDismiss: () -> Unit, onForget: () -> Unit) {
    val context = LocalContext.current
    var viewOnly by remember(c.id) { mutableStateOf(HostPrefs.viewOnly(context, c.id)) }
    val locked = c.host.inputBlocked
    AlertDialog(
        onDismissRequest = onDismiss,
        title = { Text(c.name) },
        text = {
            Column {
                Row(verticalAlignment = Alignment.CenterVertically) {
                    Column(Modifier.weight(1f).padding(end = 16.dp)) {
                        Text(stringResource(R.string.host_view_only), fontSize = 16.sp)
                        Spacer(Modifier.height(2.dp))
                        Text(
                            stringResource(if (locked) R.string.host_view_only_locked else R.string.host_view_only_hint),
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                            fontSize = 13.sp,
                        )
                    }
                    Switch(
                        checked = locked || viewOnly,
                        enabled = !locked,
                        onCheckedChange = { viewOnly = it; HostPrefs.setViewOnly(context, c.id, it) },
                    )
                }
            }
        },
        confirmButton = { TextButton(onClick = onDismiss) { Text(stringResource(R.string.host_done)) } },
        dismissButton = {
            TextButton(onClick = onForget) { Text(stringResource(R.string.computers_forget), color = MaterialTheme.colorScheme.error) }
        },
    )
}

private fun LazyListScope.group(key: String, title: String, items: List<Computer>, open: Boolean, onCard: (Computer) -> Unit, onMore: (Computer) -> Unit, toggle: () -> Unit) {
    if (items.isEmpty()) return
    item(key = "header-$key") { GroupHeader(title, open, toggle) }
    if (open) {
        items(items, key = { "$key-${it.id}" }) { ComputerCard(it, onMore = { onMore(it) }) { onCard(it) } }
    }
}

@Composable
private fun GroupHeader(title: String, open: Boolean, toggle: () -> Unit) {
    val angle by animateFloatAsState(if (open) 0f else 180f, label = "chevron")
    Row(
        Modifier.padding(top = 8.dp).clip(RoundedCornerShape(8.dp)).clickable(onClick = toggle).padding(horizontal = 6.dp, vertical = 4.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Text(title, color = MaterialTheme.colorScheme.onSurfaceVariant, fontSize = 15.sp)
        Spacer(Modifier.width(6.dp))
        Icon(
            Icons.Outlined.KeyboardArrowUp,
            contentDescription = stringResource(if (open) R.string.cd_collapse else R.string.cd_expand),
            tint = MaterialTheme.colorScheme.onSurfaceVariant,
            modifier = Modifier.size(18.dp).rotate(angle),
        )
    }
}

@Composable
private fun ComputerCard(c: Computer, onMore: () -> Unit, onClick: () -> Unit) {
    Surface(
        shape = RoundedCornerShape(16.dp),
        color = MaterialTheme.colorScheme.surface,
        modifier = Modifier.fillMaxWidth().height(104.dp),
        onClick = onClick,
    ) {
        Row(verticalAlignment = Alignment.CenterVertically) {
            Thumbnail(c, Modifier.width(176.dp).fillMaxHeight())
            Column(Modifier.weight(1f).padding(horizontal = 20.dp).alpha(if (c.online) 1f else 0.6f)) {
                Text(c.name, fontSize = 18.sp, fontWeight = FontWeight.Medium, maxLines = 1, overflow = TextOverflow.Ellipsis)
                Spacer(Modifier.height(8.dp))
                Row(verticalAlignment = Alignment.CenterVertically) {
                    Icon(
                        Icons.Outlined.DesktopWindows,
                        contentDescription = null,
                        tint = if (c.online) MaterialTheme.colorScheme.primary else MaterialTheme.colorScheme.onSurfaceVariant,
                        modifier = Modifier.size(18.dp),
                    )
                    Spacer(Modifier.width(8.dp))
                    Text(
                        (if (c.online && c.host.usb) "USB · " else "") + stringResource(
                            when (c.state) {
                                ComputerState.Connecting -> R.string.computers_connecting
                                ComputerState.Unreachable -> R.string.computers_unreachable
                                // The PC announces its protocol version: the older side updates.
                                ComputerState.NeedsUpdate -> if (c.host.proto > 1) R.string.computers_update_tablet else R.string.computers_update_pc
                                ComputerState.CertChanged -> R.string.computers_cert_changed
                                ComputerState.UnpairedByHost -> R.string.computers_unpaired_by_host
                                ComputerState.Offline -> R.string.computers_paired
                                ComputerState.Ready -> if (c.paired) R.string.computers_paired else R.string.computers_not_paired
                            },
                        ),
                        color = if (c.state in setOf(ComputerState.Unreachable, ComputerState.NeedsUpdate, ComputerState.CertChanged, ComputerState.UnpairedByHost)) MaterialTheme.colorScheme.error else MaterialTheme.colorScheme.onSurfaceVariant,
                        fontSize = 13.sp,
                    )
                }
            }
            // Paired PCs: "⋮" opens this tablet's settings for it; others just show a chevron.
            if (c.host.known || c.paired) {
                IconButton(onClick = onMore, modifier = Modifier.padding(end = 8.dp)) {
                    Icon(Icons.Outlined.MoreVert, contentDescription = stringResource(R.string.computers_more), tint = MaterialTheme.colorScheme.onSurfaceVariant)
                }
            } else {
                Icon(
                    Icons.AutoMirrored.Outlined.KeyboardArrowRight,
                    contentDescription = null,
                    tint = MaterialTheme.colorScheme.onSurfaceVariant,
                    modifier = Modifier.padding(end = 18.dp),
                )
            }
        }
    }
}

/** Last frame of the PC's screen later; for now a tinted placeholder with an online badge. */
@Composable
private fun Thumbnail(c: Computer, modifier: Modifier) {
    val base = if (c.online) MaterialTheme.colorScheme.primary else MaterialTheme.colorScheme.onSurfaceVariant
    Box(
        modifier.background(Brush.linearGradient(listOf(base.copy(alpha = 0.22f), base.copy(alpha = 0.08f)))),
        contentAlignment = Alignment.Center,
    ) {
        Icon(Icons.Outlined.DesktopWindows, contentDescription = null, tint = base.copy(alpha = 0.55f), modifier = Modifier.size(40.dp))
        AnimatedVisibility(c.online, modifier = Modifier.align(Alignment.TopStart).padding(8.dp)) {
            Row(
                Modifier.clip(RoundedCornerShape(50)).background(Color.Black.copy(alpha = 0.45f)).padding(horizontal = 8.dp, vertical = 3.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Box(Modifier.size(6.dp).clip(CircleShape).background(Color(0xFF4ADE80)))
                Spacer(Modifier.width(4.dp))
                Text(stringResource(R.string.computers_online_badge), color = Color.White, fontSize = 11.sp)
            }
        }
    }
}

@Composable
private fun EmptyState() {
    Column(Modifier.fillMaxWidth().padding(vertical = 64.dp), horizontalAlignment = Alignment.CenterHorizontally) {
        Icon(Icons.Outlined.DesktopWindows, contentDescription = null, tint = MaterialTheme.colorScheme.onSurfaceVariant, modifier = Modifier.size(56.dp))
        Spacer(Modifier.height(16.dp))
        Text(stringResource(R.string.computers_empty_title), fontSize = 18.sp, fontWeight = FontWeight.Medium)
        Spacer(Modifier.height(6.dp))
        Text(stringResource(R.string.computers_empty_body), color = MaterialTheme.colorScheme.onSurfaceVariant, fontSize = 14.sp)
    }
}
