package dev.aside.client.ui

import android.content.Context
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.gestures.detectTapGestures
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxScope
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.RowScope
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.grid.GridCells
import androidx.compose.foundation.lazy.grid.LazyVerticalGrid
import androidx.compose.foundation.lazy.grid.itemsIndexed
import androidx.compose.foundation.pager.HorizontalPager
import androidx.compose.foundation.pager.rememberPagerState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.outlined.Close
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.Icon
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateListOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import dev.aside.client.R
import kotlinx.coroutines.launch
import org.json.JSONArray
import org.json.JSONObject

/** Keyboard panel pages (design §9.7 "键盘面板布局"). */
enum class KeyboardTab { IME, SHORTCUTS, PC }

private val SheetBg = Color(0xF21B1C1E)
private val KeyBg = Color(0xFF34363A)
private val KeyDown = Color(0xFF4A4D52)

/**
 * The keyboard panel: rises from the bottom. The input-method page is just the tab bar (and a
 * composition preview) sitting on top of the tablet's own keyboard; the other two pages take
 * the lower half of the screen.
 *
 * [key] sends one Windows key (down / up) to the PC; [onKeys] is called after a shortcut or a
 * PC-keyboard key, which moves the PC's insertion point (the input-method buffer starts over).
 */
@Composable
fun BoxScope.KeyboardPanel(
    tab: KeyboardTab,
    onTab: (KeyboardTab) -> Unit,
    onClose: () -> Unit,
    key: (vk: Int, down: Boolean) -> Unit,
    onKeys: () -> Unit,
    composing: String,
    password: Boolean,
    onShowIme: () -> Unit,
) {
    val sheet = Modifier.align(Alignment.BottomCenter).fillMaxWidth()
        .clip(RoundedCornerShape(topStart = 16.dp, topEnd = 16.dp)).background(SheetBg)
    val size = if (tab == KeyboardTab.IME) Modifier.imePadding() else Modifier.fillMaxHeight(0.5f).navigationBarsPadding()
    Column(sheet.then(size)) {
        // Tabs, green underline under the current one; × on the right.
        Row(Modifier.fillMaxWidth().padding(horizontal = 8.dp), verticalAlignment = Alignment.CenterVertically) {
            listOf(KeyboardTab.IME to R.string.kb_tab_ime, KeyboardTab.SHORTCUTS to R.string.kb_tab_shortcuts, KeyboardTab.PC to R.string.kb_tab_pc).forEach { (t, label) ->
                Column(
                    Modifier.clickable { onTab(t); if (t == KeyboardTab.IME) onShowIme() }.padding(horizontal = 16.dp, vertical = 10.dp),
                    horizontalAlignment = Alignment.CenterHorizontally,
                ) {
                    Text(stringResource(label), color = if (t == tab) Color.White else Color.White.copy(alpha = 0.6f), fontSize = 15.sp)
                    Spacer(Modifier.height(5.dp))
                    Box(Modifier.width(28.dp).height(3.dp).clip(RoundedCornerShape(2.dp)).background(if (t == tab) Accent else Color.Transparent))
                }
            }
            Spacer(Modifier.weight(1f))
            Box(
                Modifier.size(40.dp).clip(CircleShape).clickable(onClick = onClose),
                contentAlignment = Alignment.Center,
            ) { Icon(Icons.Outlined.Close, contentDescription = null, tint = Color.White.copy(alpha = 0.8f), modifier = Modifier.size(22.dp)) }
        }
        when (tab) {
            KeyboardTab.IME -> ImePage(composing, password, onShowIme)
            KeyboardTab.SHORTCUTS -> ShortcutsPage(key, onKeys)
            KeyboardTab.PC -> PcKeyboard(key, onKeys)
        }
    }
}

@Composable
private fun ImePage(composing: String, password: Boolean, onShowIme: () -> Unit) {
    Row(
        Modifier.fillMaxWidth().clickable(onClick = onShowIme).padding(start = 18.dp, end = 18.dp, bottom = 10.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        val text = when {
            composing.isNotEmpty() -> composing
            password -> stringResource(R.string.kb_password)
            else -> stringResource(R.string.kb_ime_hint)
        }
        Text(
            text,
            color = if (composing.isNotEmpty()) Accent else Color.White.copy(alpha = 0.55f),
            fontSize = if (composing.isNotEmpty()) 17.sp else 13.sp,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
            modifier = Modifier.weight(1f),
        )
    }
}

// ---- shortcuts ----

/** One shortcut: its label and the keys pressed together (Windows virtual-key codes). */
data class KeyShortcut(val label: String, val vks: List<Int>)

object KeyShortcuts {
    private fun prefs(c: Context) = c.getSharedPreferences("keyboard", Context.MODE_PRIVATE)

    fun load(c: Context): List<KeyShortcut> {
        val s = prefs(c).getString("shortcuts", null) ?: return defaults(c)
        return runCatching {
            val a = JSONArray(s)
            (0 until a.length()).map { i ->
                val o = a.getJSONObject(i)
                val k = o.getJSONArray("keys")
                KeyShortcut(o.getString("label"), (0 until k.length()).map { k.getInt(it) })
            }
        }.getOrElse { defaults(c) }
    }

    fun save(c: Context, list: List<KeyShortcut>) {
        val a = JSONArray()
        list.forEach { sc -> a.put(JSONObject().put("label", sc.label).put("keys", JSONArray(sc.vks))) }
        prefs(c).edit().putString("shortcuts", a.toString()).apply()
    }

    fun defaults(c: Context): List<KeyShortcut> = listOf(
        R.string.kbsc_copy to listOf(VK_CTRL, 0x43),
        R.string.kbsc_paste to listOf(VK_CTRL, 0x56),
        R.string.kbsc_switch to listOf(VK_ALT, 0x09),
        R.string.kbsc_select_all to listOf(VK_CTRL, 0x41),
        R.string.kbsc_undo to listOf(VK_CTRL, 0x5A),
        R.string.kbsc_cut to listOf(VK_CTRL, 0x58),
        R.string.kbsc_save to listOf(VK_CTRL, 0x53),
        R.string.kbsc_desktop to listOf(VK_WIN, 0x44),
        R.string.kbsc_task_view to listOf(VK_WIN, 0x09),
        R.string.kbsc_close to listOf(VK_ALT, 0x73),
        R.string.kbsc_lock to listOf(VK_WIN, 0x4C),
        R.string.kbsc_start to listOf(VK_WIN),
        R.string.kbsc_tab to listOf(0x09),
    ).map { (label, keys) -> KeyShortcut(c.getString(label), keys) }
}

private const val VK_SHIFT = 0xA0
private const val VK_CTRL = 0xA2
private const val VK_ALT = 0xA4
private const val VK_WIN = 0x5B
private val MODIFIERS = listOf(VK_CTRL to "Ctrl", VK_SHIFT to "Shift", VK_ALT to "Alt", VK_WIN to "Win")

/** Display name of a key. */
fun vkName(vk: Int): String = when (vk) {
    in 0x41..0x5A, in 0x30..0x39 -> vk.toChar().toString()
    in 0x70..0x7B -> "F${vk - 0x6F}"
    else -> KEY_NAMES[vk] ?: MODIFIERS.firstOrNull { it.first == vk }?.second ?: "0x%02X".format(vk)
}

private val KEY_NAMES = mapOf(
    0x1B to "Esc", 0x09 to "Tab", 0x0D to "Enter", 0x20 to "Space", 0x08 to "⌫", 0x2E to "Del", 0x2D to "Ins",
    0x24 to "Home", 0x23 to "End", 0x21 to "PgUp", 0x22 to "PgDn", 0x25 to "←", 0x26 to "↑", 0x27 to "→", 0x28 to "↓",
    0x2C to "PrtSc", 0x14 to "Caps", 0x5D to "Menu",
    0xC0 to "`", 0xBD to "-", 0xBB to "=", 0xDB to "[", 0xDD to "]", 0xDC to "\\", 0xBA to ";", 0xDE to "'", 0xBC to ",", 0xBE to ".", 0xBF to "/",
)

/** Keys a shortcut can end with (editor). */
private val PICKABLE = (0x41..0x5A) + (0x30..0x39) + (0x70..0x7B) + listOf(
    0x1B, 0x09, 0x0D, 0x20, 0x08, 0x2E, 0x2D, 0x24, 0x23, 0x21, 0x22, 0x25, 0x26, 0x27, 0x28, 0x2C, 0x5D,
    0xC0, 0xBD, 0xBB, 0xDB, 0xDD, 0xDC, 0xBA, 0xDE, 0xBC, 0xBE, 0xBF,
)

private fun comboText(vks: List<Int>) = vks.joinToString("+") { vkName(it) }

@Composable
private fun ShortcutsPage(key: (Int, Boolean) -> Unit, onKeys: () -> Unit) {
    val context = LocalContext.current
    val list = remember { mutableStateListOf<KeyShortcut>().apply { addAll(KeyShortcuts.load(context)) } }
    var editing by remember { mutableStateOf(false) }
    // Index being edited in the dialog; -1 = a new one; null = closed.
    var dialog by remember { mutableStateOf<Int?>(null) }
    val save = { KeyShortcuts.save(context, list.toList()) }

    LazyVerticalGrid(
        GridCells.Adaptive(112.dp),
        Modifier.fillMaxSize().padding(horizontal = 12.dp),
        horizontalArrangement = Arrangement.spacedBy(8.dp),
        verticalArrangement = Arrangement.spacedBy(8.dp),
    ) {
        item {
            Tile(if (editing) "✓" else "✎", stringResource(if (editing) R.string.kb_done else R.string.kb_edit), highlight = editing) { editing = !editing }
        }
        itemsIndexed(list) { i, sc ->
            Box {
                Tile(comboText(sc.vks), sc.label) {
                    if (editing) {
                        dialog = i
                    } else {
                        sc.vks.forEach { key(it, true) }
                        sc.vks.reversed().forEach { key(it, false) }
                        onKeys()
                    }
                }
                if (editing) {
                    Row(Modifier.align(Alignment.TopEnd).padding(2.dp)) {
                        SmallBadge("◀") { if (i > 0) { list.add(i - 1, list.removeAt(i)); save() } }
                        SmallBadge("▶") { if (i < list.size - 1) { list.add(i + 1, list.removeAt(i)); save() } }
                        SmallBadge("×") { list.removeAt(i); save() }
                    }
                }
            }
        }
        if (editing) {
            item { Tile("+", stringResource(R.string.kb_add)) { dialog = -1 } }
            item {
                Tile("↺", stringResource(R.string.kb_reset_defaults)) {
                    list.clear(); list.addAll(KeyShortcuts.defaults(context)); save()
                }
            }
        }
    }

    dialog?.let { i ->
        ShortcutEditor(
            initial = list.getOrNull(i),
            onDismiss = { dialog = null },
            onSave = { sc ->
                if (i in list.indices) list[i] = sc else list.add(sc)
                save()
                dialog = null
            },
        )
    }
}

@Composable
private fun Tile(top: String, bottom: String, highlight: Boolean = false, onClick: () -> Unit) {
    Column(
        Modifier.fillMaxWidth().height(62.dp).clip(RoundedCornerShape(10.dp))
            .background(if (highlight) Accent else KeyBg).clickable(onClick = onClick).padding(horizontal = 8.dp, vertical = 8.dp),
        verticalArrangement = Arrangement.Center,
        horizontalAlignment = Alignment.CenterHorizontally,
    ) {
        Text(top, color = Color.White, fontSize = 14.sp, maxLines = 1, overflow = TextOverflow.Ellipsis)
        Text(bottom, color = Color.White.copy(alpha = 0.6f), fontSize = 11.sp, maxLines = 1, overflow = TextOverflow.Ellipsis)
    }
}

@Composable
private fun SmallBadge(text: String, onClick: () -> Unit) {
    Box(
        Modifier.padding(start = 2.dp).size(20.dp).clip(CircleShape).background(Color.Black.copy(alpha = 0.55f)).clickable(onClick = onClick),
        contentAlignment = Alignment.Center,
    ) { Text(text, color = Color.White, fontSize = 10.sp) }
}

@Composable
private fun ShortcutEditor(initial: KeyShortcut?, onDismiss: () -> Unit, onSave: (KeyShortcut) -> Unit) {
    var label by remember { mutableStateOf(initial?.label ?: "") }
    val mods = remember { mutableStateListOf<Int>().apply { initial?.vks?.filter { v -> MODIFIERS.any { it.first == v } }?.let { addAll(it) } } }
    var main by remember { mutableStateOf(initial?.vks?.lastOrNull { v -> MODIFIERS.none { it.first == v } }) }
    val keys = MODIFIERS.map { it.first }.filter { it in mods } + listOfNotNull(main)
    AlertDialog(
        onDismissRequest = onDismiss,
        title = { Text(stringResource(R.string.kb_editor_title)) },
        text = {
            Column(verticalArrangement = Arrangement.spacedBy(10.dp)) {
                OutlinedTextField(label, { label = it }, label = { Text(stringResource(R.string.kb_editor_label)) }, singleLine = true)
                Text(if (keys.isEmpty()) "—" else comboText(keys), fontSize = 16.sp)
                Row(horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                    MODIFIERS.forEach { (vk, name) ->
                        Chip(name, vk in mods) { if (vk in mods) mods.remove(vk) else mods.add(vk) }
                    }
                }
                Text(stringResource(R.string.kb_editor_key), fontSize = 13.sp)
                LazyVerticalGrid(GridCells.Adaptive(52.dp), Modifier.heightIn(max = 220.dp), horizontalArrangement = Arrangement.spacedBy(4.dp), verticalArrangement = Arrangement.spacedBy(4.dp)) {
                    itemsIndexed(PICKABLE) { _, vk -> Chip(vkName(vk), main == vk) { main = if (main == vk) null else vk } }
                }
            }
        },
        confirmButton = {
            TextButton(enabled = keys.isNotEmpty(), onClick = { onSave(KeyShortcut(label.ifBlank { comboText(keys) }, keys)) }) { Text(stringResource(R.string.kb_save)) }
        },
        dismissButton = { TextButton(onClick = onDismiss) { Text(stringResource(R.string.kb_cancel)) } },
    )
}

@Composable
private fun Chip(text: String, selected: Boolean, onClick: () -> Unit) {
    Box(
        Modifier.clip(RoundedCornerShape(8.dp)).background(if (selected) Accent else Color.Gray.copy(alpha = 0.2f))
            .clickable(onClick = onClick).padding(horizontal = 10.dp, vertical = 6.dp),
        contentAlignment = Alignment.Center,
    ) { Text(text, fontSize = 13.sp, color = if (selected) Color.White else Color.Unspecified, textAlign = TextAlign.Center) }
}

// ---- PC keyboard ----

private class K(val vk: Int, val label: String = vkName(vk), val weight: Float = 1f)

private val PAGE1 = listOf(
    listOf(0xC0, 0x31, 0x32, 0x33, 0x34, 0x35, 0x36, 0x37, 0x38, 0x39, 0x30, 0xBD, 0xBB).map { K(it) },
    "QWERTYUIOP".map { K(it.code) } + listOf(K(0xDB), K(0xDD), K(0xDC)),
    "ASDFGHJKL".map { K(it.code) } + listOf(K(0xBA), K(0xDE), K(0x08, "⌫", 1.6f)),
    "ZXCVBNM".map { K(it.code) } + listOf(K(0xBC), K(0xBE), K(0xBF), K(0x20, "Space", 2.4f), K(0x0D, "Enter", 1.6f)),
)

private val PAGE2 = listOf(
    listOf(K(0x1B)) + (0x70..0x75).map { K(it) } + listOf(K(0x2C), K(0x2E)),
    (0x76..0x7B).map { K(it) } + listOf(K(0x2D), K(0x24), K(0x23)),
    listOf(K(0x09), K(0x14), K(0x5D), K(0x21), K(0x22), K(0x26)),
    listOf(K(0x08, "⌫", 1.4f), K(0x0D, "Enter", 1.4f), K(0x25), K(0x28), K(0x27)),
)

@Composable
private fun PcKeyboard(key: (Int, Boolean) -> Unit, onKeys: () -> Unit) {
    var combo by remember { mutableStateOf(false) }
    // Modifiers held down in combination mode (released after the next key).
    val latched = remember { mutableStateListOf<Int>() }
    val releaseLatched = {
        latched.reversed().forEach { key(it, false) }
        latched.clear()
    }
    val pager = rememberPagerState { 2 }
    val scope = rememberCoroutineScope()
    Column(Modifier.fillMaxSize().padding(horizontal = 10.dp, vertical = 4.dp), verticalArrangement = Arrangement.spacedBy(6.dp)) {
        Row(Modifier.fillMaxWidth().weight(1f), horizontalArrangement = Arrangement.spacedBy(6.dp), verticalAlignment = Alignment.CenterVertically) {
            Row(
                Modifier.weight(2.2f).fillMaxHeight().clip(RoundedCornerShape(8.dp)).clickable {
                    if (combo) releaseLatched()
                    combo = !combo
                }.padding(horizontal = 8.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Box(
                    Modifier.size(18.dp).clip(RoundedCornerShape(4.dp)).border(1.5.dp, if (combo) Accent else Color.White.copy(alpha = 0.6f), RoundedCornerShape(4.dp))
                        .background(if (combo) Accent else Color.Transparent),
                    contentAlignment = Alignment.Center,
                ) { if (combo) Text("✓", color = Color.White, fontSize = 12.sp) }
                Spacer(Modifier.width(8.dp))
                Text(stringResource(R.string.kb_combo), color = Color.White, fontSize = 13.sp, maxLines = 1)
            }
            Spacer(Modifier.weight(0.4f))
            MODIFIERS.forEach { (vk, name) ->
                if (combo) {
                    KeyCap(name, 1.6f, highlight = vk in latched) { down ->
                        if (!down) return@KeyCap
                        if (vk in latched) { latched.remove(vk); key(vk, false) } else { latched.add(vk); key(vk, true) }
                    }
                } else {
                    KeyCap(name, 1.6f) { down -> key(vk, down); if (!down) onKeys() }
                }
            }
        }
        HorizontalPager(pager, Modifier.fillMaxWidth().weight(4f)) { page ->
            Column(Modifier.fillMaxSize(), verticalArrangement = Arrangement.spacedBy(6.dp)) {
                (if (page == 0) PAGE1 else PAGE2).forEach { row ->
                    Row(Modifier.fillMaxWidth().weight(1f), horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                        row.forEach { k ->
                            KeyCap(k.label, k.weight) { down ->
                                key(k.vk, down)
                                if (!down) {
                                    if (combo) releaseLatched()
                                    onKeys()
                                }
                            }
                        }
                    }
                }
            }
        }
        // Two dots: there is a second page (symbols, F1-F12, arrows, Esc / Del).
        Row(Modifier.fillMaxWidth().padding(bottom = 4.dp), horizontalArrangement = Arrangement.Center) {
            repeat(2) { i ->
                Box(
                    Modifier.padding(horizontal = 4.dp).size(8.dp).clip(CircleShape)
                        .background(if (pager.currentPage == i) Accent else Color.White.copy(alpha = 0.3f))
                        .clickable { scope.launch { pager.animateScrollToPage(i) } },
                )
            }
        }
    }
}

/** Pressed this long without moving: a held key (repeats on the PC). */
private const val HOLD_MS = 250L

/** A key: reports press and release (held keys repeat on the PC). */
@Composable
private fun RowScope.KeyCap(label: String, weight: Float, highlight: Boolean = false, onPress: (Boolean) -> Unit) {
    var down by remember { mutableStateOf(false) }
    val press by androidx.compose.runtime.rememberUpdatedState(onPress)
    Box(
        Modifier.weight(weight).fillMaxHeight().clip(RoundedCornerShape(8.dp))
            .background(if (highlight) Accent else if (down) KeyDown else KeyBg)
            .pointerInput(Unit) {
                // The key goes down only once it's clearly a tap (released in place) or a hold
                // (still pressed after HOLD_MS). A swipe between the pages cancels the press
                // before that, so nothing is typed.
                detectTapGestures(onPress = {
                    down = true
                    val released = kotlinx.coroutines.withTimeoutOrNull(HOLD_MS) { tryAwaitRelease() }
                    when (released) {
                        true -> { press(true); press(false) }
                        false -> {}
                        null -> {
                            press(true)
                            tryAwaitRelease()
                            press(false)
                        }
                    }
                    down = false
                })
            },
        contentAlignment = Alignment.Center,
    ) { Text(label, color = Color.White, fontSize = 15.sp, maxLines = 1) }
}
