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
import dev.aside.client.rememberDiscoveredHosts

enum class ComputerState { Connecting, Ready, Unreachable, NeedsUpdate }

/** A PC running Aside. Online ones come from discovery; offline paired ones from M3.2 on. */
data class Computer(val id: String, val name: String, val online: Boolean, val paired: Boolean, val state: ComputerState)

private fun DiscoveredHost.toComputer() = Computer(
    id = id.ifEmpty { name },
    name = name,
    online = true,
    paired = paired,
    state = when {
        proto != 1 -> ComputerState.NeedsUpdate
        status == "ready" -> ComputerState.Ready
        status == "probing" -> ComputerState.Connecting
        else -> ComputerState.Unreachable
    },
)

/** Content width cap so cards don't stretch across a landscape tablet. */
private val MaxContentWidth = 1040.dp

@Composable
fun ComputersScreen() {
    LocalNetworkGate(
        denied = { gate -> ComputerList(emptyList(), searching = false, gate = gate) },
    ) {
        ComputerList(rememberDiscoveredHosts().map { it.toComputer() }, searching = true, gate = null)
    }
}

@Composable
private fun ComputerList(computers: List<Computer>, searching: Boolean, gate: (@Composable () -> Unit)?) {
    var onlineOpen by rememberSaveable { mutableStateOf(true) }
    var offlineOpen by rememberSaveable { mutableStateOf(true) }
    val online = computers.filter { it.online }
    val offline = computers.filter { !it.online }
    val onlineTitle = stringResource(R.string.computers_online, online.size)
    val offlineTitle = stringResource(R.string.computers_offline, offline.size)

    Box(Modifier.fillMaxSize(), contentAlignment = Alignment.TopCenter) {
        LazyColumn(
            modifier = Modifier.widthIn(max = MaxContentWidth).fillMaxWidth(),
            contentPadding = PaddingValues(start = 24.dp, end = 24.dp, top = 28.dp, bottom = 24.dp),
            verticalArrangement = Arrangement.spacedBy(12.dp),
        ) {
            item {
                Row(Modifier.fillMaxWidth().padding(bottom = 8.dp), verticalAlignment = Alignment.CenterVertically) {
                    Text(stringResource(R.string.computers_title), fontSize = 30.sp, fontWeight = FontWeight.Bold, modifier = Modifier.weight(1f))
                    FilledTonalButton(onClick = { /* pairing: M3.2 */ }) {
                        Icon(Icons.Outlined.Add, contentDescription = null, modifier = Modifier.size(18.dp))
                        Spacer(Modifier.width(6.dp))
                        Text(stringResource(R.string.computers_add))
                    }
                }
            }
            if (gate != null) {
                item { gate() }
            } else if (computers.isEmpty() && searching) {
                item { EmptyState() }
            }
            group("online", onlineTitle, online, onlineOpen) { onlineOpen = !onlineOpen }
            group("offline", offlineTitle, offline, offlineOpen) { offlineOpen = !offlineOpen }
        }
    }
}

private fun LazyListScope.group(key: String, title: String, items: List<Computer>, open: Boolean, toggle: () -> Unit) {
    if (items.isEmpty()) return
    item(key = "header-$key") { GroupHeader(title, open, toggle) }
    if (open) {
        items(items, key = { it.id }) { ComputerCard(it) }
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
private fun ComputerCard(c: Computer) {
    Surface(
        shape = RoundedCornerShape(16.dp),
        color = MaterialTheme.colorScheme.surface,
        modifier = Modifier.fillMaxWidth().height(104.dp),
        onClick = { /* connect: M3.3 */ },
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
                        stringResource(
                            when (c.state) {
                                ComputerState.Connecting -> R.string.computers_connecting
                                ComputerState.Unreachable -> R.string.computers_unreachable
                                ComputerState.NeedsUpdate -> R.string.computers_needs_update
                                ComputerState.Ready -> if (c.paired) R.string.computers_paired else R.string.computers_not_paired
                            },
                        ),
                        color = if (c.state == ComputerState.Unreachable || c.state == ComputerState.NeedsUpdate) MaterialTheme.colorScheme.error else MaterialTheme.colorScheme.onSurfaceVariant,
                        fontSize = 13.sp,
                    )
                }
            }
            Icon(
                Icons.AutoMirrored.Outlined.KeyboardArrowRight,
                contentDescription = null,
                tint = MaterialTheme.colorScheme.onSurfaceVariant,
                modifier = Modifier.padding(end = 18.dp),
            )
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
