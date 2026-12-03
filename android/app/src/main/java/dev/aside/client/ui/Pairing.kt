package dev.aside.client.ui

import android.Manifest
import android.content.pm.PackageManager
import androidx.activity.compose.BackHandler
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.aspectRatio
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.statusBarsPadding
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.outlined.ArrowBack
import androidx.compose.material.icons.outlined.DesktopWindows
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.Button
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.core.content.ContextCompat
import dev.aside.client.DiscoveredHost
import dev.aside.client.Native
import dev.aside.client.PairResult
import dev.aside.client.R
import dev.aside.client.parsePairResult
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext

/** Message for a failed pairing. */
@Composable
fun pairErrorText(r: PairResult): String = when (r.error) {
    "badCode" -> if ((r.left ?: 0) > 0) stringResource(R.string.pair_err_badCode, r.left ?: 0) else stringResource(R.string.pair_err_badCode_none)
    "closed" -> stringResource(R.string.pair_err_closed)
    "badSecret" -> stringResource(R.string.pair_err_badSecret)
    "invalidQr" -> stringResource(R.string.pair_err_invalidQr)
    "unreachable" -> stringResource(R.string.pair_err_unreachable)
    "hostNotVerified" -> stringResource(R.string.pair_err_hostNotVerified)
    else -> stringResource(R.string.pair_err_failed)
}

/**
 * "Add computer": scan the QR code the PC shows (Aside → Add a device), or pick a discovered PC
 * and type its 6-digit code.
 */
@Composable
fun PairScreen(hosts: List<DiscoveredHost>, onDone: (String?) -> Unit) {
    val context = LocalContext.current
    val scope = rememberCoroutineScope()
    var cameraOk by remember { mutableStateOf(ContextCompat.checkSelfPermission(context, Manifest.permission.CAMERA) == PackageManager.PERMISSION_GRANTED) }
    val cameraLauncher = rememberLauncherForActivityResult(ActivityResultContracts.RequestPermission()) { cameraOk = it }
    var working by remember { mutableStateOf(false) }
    var result by remember { mutableStateOf<PairResult?>(null) }
    // Bumped to restart the scanner after a failed attempt.
    var scanRound by remember { mutableIntStateOf(0) }
    var picking by remember { mutableStateOf(false) }
    var codeFor by remember { mutableStateOf<DiscoveredHost?>(null) }

    BackHandler { onDone(null) }

    Column(Modifier.fillMaxSize().background(MaterialTheme.colorScheme.background).statusBarsPadding()) {
        Row(Modifier.fillMaxWidth().padding(horizontal = 8.dp, vertical = 8.dp), verticalAlignment = Alignment.CenterVertically) {
            IconButton(onClick = { onDone(null) }) { Icon(Icons.AutoMirrored.Outlined.ArrowBack, contentDescription = null) }
            Text(stringResource(R.string.pair_title), fontSize = 22.sp, fontWeight = FontWeight.Bold)
        }
        Column(
            Modifier.fillMaxSize().verticalScroll(rememberScrollState()).padding(24.dp),
            horizontalAlignment = Alignment.CenterHorizontally,
        ) {
            Text(stringResource(R.string.pair_scan_hint), color = MaterialTheme.colorScheme.onSurfaceVariant, textAlign = TextAlign.Center, modifier = Modifier.widthIn(max = 480.dp))
            Spacer(Modifier.height(20.dp))
            Box(
                Modifier.widthIn(max = 420.dp).fillMaxWidth().aspectRatio(1f).clip(RoundedCornerShape(20.dp)).background(Color.Black),
                contentAlignment = Alignment.Center,
            ) {
                when {
                    !cameraOk -> Column(horizontalAlignment = Alignment.CenterHorizontally, modifier = Modifier.padding(24.dp)) {
                        Text(stringResource(R.string.pair_camera_needed), color = Color.White, textAlign = TextAlign.Center)
                        Spacer(Modifier.height(12.dp))
                        Button(onClick = { cameraLauncher.launch(Manifest.permission.CAMERA) }) { Text(stringResource(R.string.pair_camera_allow)) }
                    }
                    working -> CircularProgressIndicator(color = Color.White)
                    else -> androidx.compose.runtime.key(scanRound) {
                        QrScanner(onResult = { text ->
                            working = true
                            result = null
                            scope.launch {
                                val r = withContext(Dispatchers.IO) { parsePairResult(Native.pairQr(text)) }
                                working = false
                                if (r.ok) onDone(r.name) else {
                                    result = r
                                    scanRound++
                                }
                            }
                        }, modifier = Modifier.fillMaxSize())
                    }
                }
            }
            Spacer(Modifier.height(16.dp))
            if (working) Text(stringResource(R.string.pair_working), color = MaterialTheme.colorScheme.onSurfaceVariant)
            result?.let { Text(pairErrorText(it), color = MaterialTheme.colorScheme.error, textAlign = TextAlign.Center, modifier = Modifier.widthIn(max = 480.dp)) }
            Spacer(Modifier.height(16.dp))
            TextButton(onClick = { picking = true }) { Text(stringResource(R.string.pair_use_code)) }
        }
    }

    if (picking) {
        val candidates = hosts.filter { it.online && !it.paired && it.status == "ready" }
        AlertDialog(
            onDismissRequest = { picking = false },
            title = { Text(stringResource(R.string.pair_pick_title)) },
            text = {
                if (candidates.isEmpty()) Text(stringResource(R.string.pair_pick_none))
                else Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                    candidates.forEach { h ->
                        Surface(
                            shape = RoundedCornerShape(12.dp),
                            color = MaterialTheme.colorScheme.surfaceContainer,
                            onClick = { picking = false; codeFor = h },
                            modifier = Modifier.fillMaxWidth(),
                        ) {
                            Row(Modifier.padding(14.dp), verticalAlignment = Alignment.CenterVertically) {
                                Icon(Icons.Outlined.DesktopWindows, contentDescription = null, tint = MaterialTheme.colorScheme.primary, modifier = Modifier.size(22.dp))
                                Spacer(Modifier.size(12.dp))
                                Text(h.name, fontSize = 16.sp)
                            }
                        }
                    }
                }
            },
            confirmButton = { TextButton(onClick = { picking = false }) { Text(stringResource(R.string.pair_cancel)) } },
        )
    }
    codeFor?.let { h -> CodePairDialog(h, onDismiss = { codeFor = null }, onPaired = { name -> codeFor = null; onDone(name) }) }
}

/** Enter a PC's 6-digit pairing code. */
@Composable
fun CodePairDialog(host: DiscoveredHost, onDismiss: () -> Unit, onPaired: (String) -> Unit) {
    val scope = rememberCoroutineScope()
    var code by remember { mutableStateOf("") }
    var working by remember { mutableStateOf(false) }
    var result by remember { mutableStateOf<PairResult?>(null) }
    fun submit() {
        if (code.length != 6 || working) return
        working = true
        result = null
        scope.launch {
            val r = withContext(Dispatchers.IO) { parsePairResult(Native.pairCode(host.id, code)) }
            working = false
            if (r.ok) onPaired(r.name ?: host.name) else {
                result = r
                code = ""
            }
        }
    }
    AlertDialog(
        onDismissRequest = { if (!working) onDismiss() },
        title = { Text(stringResource(R.string.pair_code_title, host.name)) },
        text = {
            Column {
                Text(stringResource(R.string.pair_code_hint), color = MaterialTheme.colorScheme.onSurfaceVariant)
                Spacer(Modifier.height(16.dp))
                OutlinedTextField(
                    value = code,
                    onValueChange = { v -> code = v.filter(Char::isDigit).take(6); if (code.length == 6) submit() },
                    label = { Text(stringResource(R.string.pair_code_label)) },
                    singleLine = true,
                    enabled = !working,
                    keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.NumberPassword),
                    textStyle = MaterialTheme.typography.headlineSmall.copy(letterSpacing = 6.sp),
                    modifier = Modifier.fillMaxWidth(),
                )
                result?.let {
                    Spacer(Modifier.height(10.dp))
                    Text(pairErrorText(it), color = MaterialTheme.colorScheme.error)
                }
            }
        },
        confirmButton = {
            Button(onClick = ::submit, enabled = code.length == 6 && !working) {
                if (working) CircularProgressIndicator(Modifier.size(18.dp), strokeWidth = 2.dp, color = MaterialTheme.colorScheme.onPrimary)
                else Text(stringResource(R.string.pair_submit))
            }
        },
        dismissButton = { TextButton(onClick = onDismiss, enabled = !working) { Text(stringResource(R.string.pair_cancel)) } },
    )
}
