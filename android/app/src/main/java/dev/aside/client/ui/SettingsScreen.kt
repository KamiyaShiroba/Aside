package dev.aside.client.ui

import androidx.compose.foundation.clickable
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import dev.aside.client.BarSide
import dev.aside.client.InputPrefs
import dev.aside.client.KeyService
import dev.aside.client.PenAction
import dev.aside.client.PenButton
import dev.aside.client.PenButtons
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import dev.aside.client.Native
import dev.aside.client.R
import dev.aside.client.UpdateCheckResult
import dev.aside.client.UpdateChecker
import dev.aside.client.UpdateInfo
import kotlinx.coroutines.launch

@Composable
fun SettingsScreen(
    update: UpdateInfo? = null,
    onUpdateChange: (UpdateInfo?) -> Unit = {},
) {
    val context = LocalContext.current
    val appVersion = remember { context.packageManager.getPackageInfo(context.packageName, 0).versionName ?: "?" }
    val coreVersion = remember { runCatching { Native.version() }.getOrElse { "—" } }

    Box(Modifier.fillMaxSize(), contentAlignment = Alignment.TopCenter) {
        LazyColumn(
            modifier = Modifier.widthIn(max = 1040.dp).fillMaxWidth(),
            contentPadding = PaddingValues(start = 24.dp, end = 24.dp, top = 28.dp, bottom = 24.dp),
            verticalArrangement = Arrangement.spacedBy(12.dp),
        ) {
            item { Text(stringResource(R.string.settings_title), fontSize = 30.sp, fontWeight = FontWeight.Bold, modifier = Modifier.padding(bottom = 8.dp)) }
            item { SectionTitle(stringResource(R.string.settings_input)) }
            item {
                Surface(shape = RoundedCornerShape(16.dp), color = MaterialTheme.colorScheme.surface) {
                    Column {
                        BarSideRow()
                        HorizontalDivider(color = MaterialTheme.colorScheme.outlineVariant, modifier = Modifier.padding(start = 20.dp))
                        TrackpadSpeedRow()
                    }
                }
            }
            item { SectionTitle(stringResource(R.string.settings_keyboard)) }
            item { KeyPassThroughRow() }
            item {
                Text(stringResource(R.string.settings_key_passthrough_hint), color = MaterialTheme.colorScheme.onSurfaceVariant, fontSize = 13.sp, modifier = Modifier.padding(horizontal = 6.dp))
            }
            item { SectionTitle(stringResource(R.string.settings_pen_buttons)) }
            item {
                Surface(shape = RoundedCornerShape(16.dp), color = MaterialTheme.colorScheme.surface) {
                    Column {
                        PenButton.entries.forEachIndexed { i, b ->
                            if (i > 0) HorizontalDivider(color = MaterialTheme.colorScheme.outlineVariant, modifier = Modifier.padding(start = 20.dp))
                            PenButtonRow(b)
                        }
                    }
                }
            }
            item {
                Text(stringResource(R.string.settings_pen_buttons_hint), color = MaterialTheme.colorScheme.onSurfaceVariant, fontSize = 13.sp, modifier = Modifier.padding(horizontal = 6.dp))
            }
            item { SectionTitle(stringResource(R.string.settings_advanced)) }
            item { LiveCompositionRow() }
            item {
                Text(stringResource(R.string.kb_live_hint), color = MaterialTheme.colorScheme.onSurfaceVariant, fontSize = 13.sp, modifier = Modifier.padding(horizontal = 6.dp))
            }
            item { SectionTitle(stringResource(R.string.settings_about)) }
            item {
                Surface(shape = RoundedCornerShape(16.dp), color = MaterialTheme.colorScheme.surface) {
                    Column {
                        InfoRow(stringResource(R.string.settings_app_version), appVersion)
                        HorizontalDivider(color = MaterialTheme.colorScheme.outlineVariant, modifier = Modifier.padding(start = 20.dp))
                        InfoRow(stringResource(R.string.settings_core_version), coreVersion)
                        HorizontalDivider(color = MaterialTheme.colorScheme.outlineVariant, modifier = Modifier.padding(start = 20.dp))
                        UpdateCheckRow(update, onUpdateChange)
                    }
                }
            }
        }
    }
}

/** Keyboard panel, input-method page: send composition as it changes (design §9.10). */
@Composable
private fun LiveCompositionRow() {
    val context = LocalContext.current
    val prefs = remember { context.getSharedPreferences("keyboard", android.content.Context.MODE_PRIVATE) }
    var on by remember { mutableStateOf(prefs.getBoolean("live", false)) }
    Surface(shape = RoundedCornerShape(16.dp), color = MaterialTheme.colorScheme.surface) {
        Row(
            Modifier.fillMaxWidth().heightIn(min = 60.dp).padding(horizontal = 20.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Text(stringResource(R.string.kb_live), fontSize = 16.sp, modifier = Modifier.weight(1f))
            androidx.compose.material3.Switch(checked = on, onCheckedChange = { on = it; prefs.edit().putBoolean("live", it).apply() })
        }
    }
}

@Composable
private fun KeyPassThroughRow() {
    val context = LocalContext.current
    var on by remember { mutableStateOf(KeyService.enabled(context)) }
    // Back from Android's accessibility settings: re-check.
    androidx.lifecycle.compose.LifecycleResumeEffect(Unit) {
        on = KeyService.enabled(context)
        onPauseOrDispose { }
    }
    Surface(shape = RoundedCornerShape(16.dp), color = MaterialTheme.colorScheme.surface) {
        Row(
            Modifier.fillMaxWidth().heightIn(min = 60.dp).clickable {
                context.startActivity(android.content.Intent(android.provider.Settings.ACTION_ACCESSIBILITY_SETTINGS))
            }.padding(horizontal = 20.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Text(stringResource(R.string.settings_key_passthrough), fontSize = 16.sp, modifier = Modifier.weight(1f))
            Text(
                stringResource(if (on) R.string.settings_key_on else R.string.settings_key_off),
                color = if (on) MaterialTheme.colorScheme.onSurfaceVariant else MaterialTheme.colorScheme.primary,
                fontSize = 15.sp,
            )
        }
    }
}

@Composable
private fun BarSideRow() {
    val context = LocalContext.current
    var side by remember { mutableStateOf(InputPrefs.barSide(context)) }
    var open by remember { mutableStateOf(false) }
    val label = { b: BarSide -> when (b) {
        BarSide.RIGHT -> R.string.settings_bar_right
        BarSide.LEFT -> R.string.settings_bar_left
        BarSide.HIDDEN -> R.string.settings_bar_hidden
    } }
    Row(
        Modifier.fillMaxWidth().heightIn(min = 60.dp).clickable { open = true }.padding(horizontal = 20.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Text(stringResource(R.string.settings_bar_side), fontSize = 16.sp, modifier = Modifier.weight(1f))
        Box {
            Text(stringResource(label(side)), color = MaterialTheme.colorScheme.primary, fontSize = 15.sp)
            DropdownMenu(expanded = open, onDismissRequest = { open = false }) {
                BarSide.entries.forEach { b ->
                    DropdownMenuItem(
                        text = { Text(stringResource(label(b))) },
                        onClick = { side = b; InputPrefs.setBarSide(context, b); open = false },
                    )
                }
            }
        }
    }
}

@Composable
private fun TrackpadSpeedRow() {
    val context = LocalContext.current
    var speed by remember { mutableStateOf(InputPrefs.trackpadSpeed(context)) }
    Row(
        Modifier.fillMaxWidth().heightIn(min = 60.dp).padding(horizontal = 20.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Text(stringResource(R.string.settings_trackpad_speed), fontSize = 16.sp, modifier = Modifier.weight(1f))
        androidx.compose.material3.Slider(
            value = speed,
            onValueChange = { speed = (it * 10).toInt() / 10f },
            onValueChangeFinished = { InputPrefs.setTrackpadSpeed(context, speed) },
            valueRange = 0.5f..4f,
            modifier = Modifier.widthIn(max = 280.dp).weight(1f),
        )
        Text("%.1f×".format(speed), fontSize = 15.sp, modifier = Modifier.padding(start = 12.dp).widthIn(min = 40.dp))
    }
}

@Composable
private fun PenButtonRow(b: PenButton) {
    val context = LocalContext.current
    var action by remember { mutableStateOf(PenButtons.action(context, b)) }
    var open by remember { mutableStateOf(false) }
    Row(
        Modifier.fillMaxWidth().heightIn(min = 60.dp).clickable { open = true }.padding(horizontal = 20.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Text(stringResource(penButtonLabel(b)), fontSize = 16.sp, modifier = Modifier.weight(1f))
        Box {
            Text(stringResource(penActionLabel(action)), color = MaterialTheme.colorScheme.primary, fontSize = 15.sp)
            DropdownMenu(expanded = open, onDismissRequest = { open = false }) {
                PenAction.entries.forEach { a ->
                    DropdownMenuItem(
                        text = { Text(stringResource(penActionLabel(a))) },
                        onClick = { action = a; PenButtons.set(context, b, a); open = false },
                    )
                }
            }
        }
    }
}

private fun penButtonLabel(b: PenButton) = when (b) {
    PenButton.UPPER -> R.string.pen_button_upper
    PenButton.LOWER -> R.string.pen_button_lower
    PenButton.SEPARATE -> R.string.pen_button_separate
}

private fun penActionLabel(a: PenAction) = when (a) {
    PenAction.ERASER_HOLD -> R.string.pen_action_eraser
    PenAction.BARREL_HOLD -> R.string.pen_action_barrel
    PenAction.RIGHT_CLICK -> R.string.pen_action_right_click
    PenAction.UNDO -> R.string.pen_action_undo
    PenAction.REDO -> R.string.pen_action_redo
    PenAction.PASS_THROUGH -> R.string.pen_action_pass
    PenAction.NONE -> R.string.pen_action_none
}

@Composable
private fun SectionTitle(text: String) {
    Text(text, color = MaterialTheme.colorScheme.onSurfaceVariant, fontSize = 15.sp, modifier = Modifier.padding(start = 6.dp, top = 8.dp))
}

@Composable
private fun UpdateCheckRow(update: UpdateInfo?, onUpdateChange: (UpdateInfo?) -> Unit) {
    val context = LocalContext.current
    val scope = rememberCoroutineScope()
    var checking by remember { mutableStateOf(false) }
    var statusText by remember { mutableStateOf<String?>(null) }
    var showDialog by remember { mutableStateOf(false) }

    val latestMsg = stringResource(R.string.settings_update_latest)
    val failedMsg = stringResource(R.string.settings_update_failed)

    val detail = when {
        checking -> stringResource(R.string.settings_update_checking)
        update != null -> stringResource(R.string.settings_update_available, update.version)
        statusText != null -> statusText!!
        else -> ""
    }
    val detailColor = if (update != null) MaterialTheme.colorScheme.primary else MaterialTheme.colorScheme.onSurfaceVariant

    Row(
        Modifier.fillMaxWidth().heightIn(min = 60.dp).clickable(enabled = !checking) {
            if (update != null) {
                showDialog = true
                return@clickable
            }
            checking = true
            statusText = null
            scope.launch {
                when (val r = UpdateChecker.checkNow(context)) {
                    is UpdateCheckResult.Available -> {
                        onUpdateChange(r.info)
                        showDialog = true
                    }
                    UpdateCheckResult.UpToDate -> {
                        onUpdateChange(null)
                        statusText = latestMsg
                    }
                    UpdateCheckResult.Error -> {
                        statusText = failedMsg
                    }
                }
                checking = false
            }
        }.padding(horizontal = 20.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Text(stringResource(R.string.settings_update_check), fontSize = 16.sp, modifier = Modifier.weight(1f))
        if (detail.isNotEmpty()) {
            Text(detail, color = detailColor, fontSize = 15.sp)
        }
    }

    if (showDialog && update != null) {
        AlertDialog(
            onDismissRequest = { showDialog = false },
            title = { Text(stringResource(R.string.update_available_title, update.version)) },
            text = {
                Text(
                    update.notes.ifEmpty { stringResource(R.string.update_available_body) },
                    modifier = Modifier.verticalScroll(rememberScrollState()),
                )
            },
            confirmButton = {
                TextButton(onClick = {
                    showDialog = false
                    UpdateChecker.openReleasePage(context, update.pageUrl)
                }) {
                    Text(stringResource(R.string.update_open))
                }
            },
            dismissButton = {
                TextButton(onClick = { showDialog = false }) {
                    Text(stringResource(R.string.kb_cancel))
                }
            },
        )
    }
}

@Composable
private fun InfoRow(title: String, value: String) {
    Row(Modifier.fillMaxWidth().heightIn(min = 60.dp).padding(horizontal = 20.dp), verticalAlignment = Alignment.CenterVertically) {
        Text(title, fontSize = 16.sp, modifier = Modifier.weight(1f))
        Text(value, color = MaterialTheme.colorScheme.onSurfaceVariant, fontSize = 15.sp)
    }
}
