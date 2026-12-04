package dev.aside.client.ui

import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.slideInHorizontally
import androidx.compose.animation.slideOutHorizontally
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.gestures.detectDragGestures
import androidx.compose.foundation.gestures.detectTapGestures
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxScope
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.outlined.ArrowBack
import androidx.compose.material.icons.automirrored.outlined.KeyboardArrowRight
import androidx.compose.material.icons.outlined.Close
import androidx.compose.material3.Icon
import androidx.compose.material3.Switch
import androidx.compose.material3.SwitchDefaults
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.shadow
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.layout.onSizeChanged
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.IntSize
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import kotlinx.coroutines.delay
import kotlin.math.roundToInt

/** Accent of the stream overlay (the app's green). */
val Accent = AsideGreen
private val PanelBg = Color(0xEB2A2C2F)
private val RailBg = Color(0xF0161718)
private val CardBg = Color.White.copy(alpha = 0.08f)

// ---------------------------------------------------------------------------------------------
// Floating ball
// ---------------------------------------------------------------------------------------------

/**
 * The floating ball (design §9.7): a round button that can be dragged anywhere and snaps to
 * the nearer left / right edge when let go. Tapping it opens the side rail on that edge.
 * Left alone for a few seconds it fades to half its opacity. [yFrac] is the ball's centre as
 * a fraction of the screen height.
 */
@Composable
fun BoxScope.FloatingBall(left: Boolean, yFrac: Float, onMoved: (left: Boolean, yFrac: Float) -> Unit, onClick: () -> Unit) {
    val density = LocalDensity.current
    val sizePx = with(density) { BALL.toPx() }
    val marginPx = with(density) { 8.dp.toPx() }
    var box by remember { mutableStateOf(IntSize.Zero) }
    // While dragging: free position; otherwise derived from the saved edge + height.
    var drag by remember { mutableStateOf<Offset?>(null) }
    // Bumped by every touch: restarts the fade timer.
    var touched by remember { mutableIntStateOf(0) }
    var faded by remember { mutableStateOf(false) }
    LaunchedEffect(touched) {
        faded = false
        delay(BALL_FADE_MS)
        faded = true
    }
    val alpha by animateFloatAsState(if (faded && drag == null) 0.5f else 1f, label = "ball")
    Box(Modifier.matchParentSize().onSizeChanged { box = it })
    if (box == IntSize.Zero) return
    val restX = if (left) marginPx else box.width - sizePx - marginPx
    val restY = (yFrac * box.height - sizePx / 2).coerceIn(marginPx, box.height - sizePx - marginPx)
    val pos = drag ?: Offset(restX, restY)
    val latestLeft by rememberUpdatedState(left)
    val latestY by rememberUpdatedState(yFrac)
    Box(
        Modifier
            // The stream screen centres its children: measure from the top-left corner.
            .align(Alignment.TopStart)
            .offset { IntOffset(pos.x.roundToInt(), pos.y.roundToInt()) }
            .size(BALL)
            .alpha(alpha)
            .shadow(6.dp, CircleShape)
            .clip(CircleShape)
            .background(Color(0xE0262729))
            .border(1.dp, Color.White.copy(alpha = 0.25f), CircleShape)
            .pointerInput(Unit) {
                detectTapGestures(onPress = { touched++ }) { onClick() }
            }
            .pointerInput(box) {
                detectDragGestures(
                    onDragStart = {
                        touched++
                        drag = Offset(
                            if (latestLeft) marginPx else box.width - sizePx - marginPx,
                            (latestY * box.height - sizePx / 2).coerceIn(marginPx, box.height - sizePx - marginPx),
                        )
                    },
                    onDragEnd = {
                        drag?.let { d ->
                            val l = d.x + sizePx / 2 < box.width / 2f
                            onMoved(l, ((d.y + sizePx / 2) / box.height).coerceIn(0f, 1f))
                        }
                        drag = null
                        touched++
                    },
                    onDragCancel = { drag = null; touched++ },
                ) { change, amount ->
                    change.consume()
                    drag = drag?.let {
                        Offset(
                            (it.x + amount.x).coerceIn(0f, box.width - sizePx),
                            (it.y + amount.y).coerceIn(0f, box.height - sizePx),
                        )
                    }
                }
            },
        contentAlignment = Alignment.Center,
    ) { ControlsIcon(Modifier.size(24.dp), Color.White.copy(alpha = 0.9f)) }
}

private val BALL = 52.dp
private const val BALL_FADE_MS = 3000L

/** Two stacked "toggle" pills: the ball's and the rail's Controls icon. */
@Composable
fun ControlsIcon(modifier: Modifier, color: Color) {
    Canvas(modifier) {
        val stroke = 1.6.dp.toPx()
        val h = size.height * 0.36f
        val r = CornerRadius(h / 2, h / 2)
        val w = size.width
        val top = size.height * 0.1f
        val bottom = size.height * 0.54f
        drawRoundRect(color, Offset(stroke / 2, top), Size(w - stroke, h), r, style = Stroke(stroke))
        drawRoundRect(color, Offset(stroke / 2, bottom), Size(w - stroke, h), r, style = Stroke(stroke))
        drawCircle(color, h * 0.22f, Offset(h * 0.55f, top + h / 2))
        drawCircle(color, h * 0.22f, Offset(w - h * 0.55f, bottom + h / 2))
    }
}

// ---------------------------------------------------------------------------------------------
// Side rail + panel
// ---------------------------------------------------------------------------------------------

/** One button of the side rail: an icon (vector or custom drawing) and a label. */
class BarItem(
    val label: String,
    val icon: ImageVector? = null,
    val drawIcon: (@Composable (Color) -> Unit)? = null,
    val active: Boolean = false,
    val onClick: () -> Unit,
)

/**
 * The side rail: a full-height column on one edge with the most used buttons, spread over its
 * height (like UU's). [panel], when not null, is the large panel shown on its inner side.
 * Tapping outside both closes everything.
 */
@Composable
fun BoxScope.SideRail(
    left: Boolean,
    open: Boolean,
    onClose: () -> Unit,
    items: List<BarItem>,
    panel: (@Composable ColumnScope.() -> Unit)?,
) {
    if (open) {
        Box(Modifier.fillMaxSize().clickable(remember { MutableInteractionSource() }, indication = null) { onClose() })
    }
    val edge = if (left) Alignment.CenterStart else Alignment.CenterEnd
    AnimatedVisibility(
        visible = open,
        modifier = Modifier.align(edge).fillMaxHeight(),
        enter = slideInHorizontally { if (left) -it else it } + fadeIn(),
        exit = slideOutHorizontally { if (left) -it else it } + fadeOut(),
    ) {
        Row(Modifier.fillMaxHeight()) {
            val rail = @Composable {
                Column(
                    Modifier.fillMaxHeight().width(80.dp).background(RailBg)
                        // Swallow taps on the rail's empty space (they would close it).
                        .clickable(remember { MutableInteractionSource() }, indication = null) {}
                        .padding(vertical = 24.dp),
                    verticalArrangement = Arrangement.SpaceEvenly,
                    horizontalAlignment = Alignment.CenterHorizontally,
                ) {
                    items.forEach { item ->
                        val tint = if (item.active) Accent else Color.White.copy(alpha = 0.9f)
                        Column(
                            Modifier.fillMaxWidth()
                                .clickable(remember { MutableInteractionSource() }, indication = null) { item.onClick() }
                                .padding(vertical = 8.dp, horizontal = 4.dp),
                            horizontalAlignment = Alignment.CenterHorizontally,
                        ) {
                            when {
                                item.drawIcon != null -> item.drawIcon.invoke(tint)
                                item.icon != null -> Icon(item.icon, contentDescription = null, tint = tint, modifier = Modifier.size(26.dp))
                            }
                            Text(item.label, color = tint, fontSize = 11.sp, textAlign = TextAlign.Center, maxLines = 2, lineHeight = 13.sp, modifier = Modifier.padding(top = 4.dp))
                        }
                    }
                }
            }
            val big = @Composable {
                if (panel != null) {
                    Column(
                        Modifier.fillMaxHeight().width(380.dp).background(PanelBg)
                            .clickable(remember { MutableInteractionSource() }, indication = null) {}
                            .verticalScroll(rememberScrollState()).padding(horizontal = 16.dp, vertical = 14.dp),
                        verticalArrangement = Arrangement.spacedBy(12.dp),
                        content = panel,
                    )
                }
            }
            // The panel sits on the inner side of the rail.
            if (left) { rail(); big() } else { big(); rail() }
        }
    }
}

/** Title bar of a second-level panel page: back arrow + centred title. */
@Composable
fun PanelHeader(title: String, onBack: () -> Unit) {
    Box(Modifier.fillMaxWidth().height(40.dp)) {
        Icon(
            Icons.AutoMirrored.Outlined.ArrowBack, contentDescription = null, tint = Color.White,
            modifier = Modifier.align(Alignment.CenterStart).size(36.dp).clip(CircleShape).clickable { onBack() }.padding(6.dp),
        )
        Text(title, color = Color.White, fontSize = 16.sp, modifier = Modifier.align(Alignment.Center))
    }
}

/** A large button at the top of the panel (exit, view only…). */
@Composable
fun PanelTile(icon: ImageVector, label: String, active: Boolean = false, enabled: Boolean = true, onClick: () -> Unit) {
    Column(
        Modifier.width(96.dp).height(76.dp).clip(RoundedCornerShape(14.dp))
            .background(if (active) Accent else CardBg)
            .clickable(enabled = enabled) { onClick() }.padding(8.dp),
        horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.Center,
    ) {
        val a = if (enabled) 1f else 0.4f
        Icon(icon, contentDescription = null, tint = Color.White.copy(alpha = a), modifier = Modifier.size(24.dp))
        Text(label, color = Color.White.copy(alpha = 0.9f * a), fontSize = 12.sp, textAlign = TextAlign.Center, maxLines = 1, modifier = Modifier.padding(top = 6.dp))
    }
}

/** Small grey section title inside the panel. */
@Composable
fun PanelTitle(text: String) {
    Text(text, color = Color.White.copy(alpha = 0.6f), fontSize = 12.sp, modifier = Modifier.padding(top = 2.dp, start = 2.dp))
}

/** A rounded group of rows. */
@Composable
fun PanelCard(content: @Composable ColumnScope.() -> Unit) {
    Column(Modifier.fillMaxWidth().clip(RoundedCornerShape(14.dp)).background(CardBg), content = content)
}

/** A row that opens a second-level page (">" on the right, optional value before it). */
@Composable
fun PanelLinkRow(icon: ImageVector?, title: String, value: String? = null, onClick: () -> Unit) {
    Row(
        Modifier.fillMaxWidth().heightIn(min = 52.dp).clickable { onClick() }.padding(horizontal = 14.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        if (icon != null) {
            Icon(icon, contentDescription = null, tint = Color.White.copy(alpha = 0.9f), modifier = Modifier.size(22.dp))
            Spacer(Modifier.width(12.dp))
        }
        Text(title, color = Color.White, fontSize = 15.sp, modifier = Modifier.weight(1f))
        if (value != null) Text(value, color = Color.White.copy(alpha = 0.6f), fontSize = 13.sp)
        Icon(Icons.AutoMirrored.Outlined.KeyboardArrowRight, contentDescription = null, tint = Color.White.copy(alpha = 0.5f), modifier = Modifier.size(20.dp))
    }
}

/** A row with a switch (and an optional hint under the title). */
@Composable
fun PanelSwitchRow(title: String, hint: String? = null, checked: Boolean, enabled: Boolean = true, onChange: (Boolean) -> Unit) {
    Row(
        Modifier.fillMaxWidth().heightIn(min = 52.dp).clickable(enabled = enabled) { onChange(!checked) }.padding(horizontal = 14.dp, vertical = 8.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Column(Modifier.weight(1f)) {
            Text(title, color = Color.White.copy(alpha = if (enabled) 1f else 0.5f), fontSize = 15.sp)
            if (hint != null) Text(hint, color = Color.White.copy(alpha = 0.5f), fontSize = 11.sp, lineHeight = 14.sp)
        }
        Switch(
            checked = checked, enabled = enabled, onCheckedChange = onChange,
            colors = SwitchDefaults.colors(checkedTrackColor = Accent, checkedThumbColor = Color.White, uncheckedTrackColor = Color.White.copy(alpha = 0.15f), uncheckedBorderColor = Color.Transparent, uncheckedThumbColor = Color.White),
        )
    }
}

/** A key / value line (network status page). */
@Composable
fun PanelInfoRow(title: String, value: String) {
    Row(Modifier.fillMaxWidth().padding(horizontal = 14.dp, vertical = 7.dp)) {
        Text(title, color = Color.White.copy(alpha = 0.65f), fontSize = 13.sp, modifier = Modifier.weight(1f))
        Text(value, color = Color.White, fontSize = 13.sp, textAlign = TextAlign.End, modifier = Modifier.weight(1.2f))
    }
}

/** Segmented control: one of [labels] (each with an optional second line), [selected] highlighted. */
@Composable
fun Segmented(labels: List<Pair<String, String?>>, selected: Int, onSelect: (Int) -> Unit) {
    Row(
        Modifier.fillMaxWidth().clip(RoundedCornerShape(12.dp)).background(Color.Black.copy(alpha = 0.25f)).padding(4.dp),
        horizontalArrangement = Arrangement.spacedBy(4.dp),
    ) {
        labels.forEachIndexed { i, (l, sub) ->
            Column(
                Modifier.weight(1f).heightIn(min = 42.dp).clip(RoundedCornerShape(9.dp))
                    .background(if (i == selected) Accent else Color.Transparent)
                    .clickable { onSelect(i) }.padding(vertical = 6.dp),
                horizontalAlignment = Alignment.CenterHorizontally,
                verticalArrangement = Arrangement.Center,
            ) {
                Text(l, color = Color.White, fontSize = 14.sp, maxLines = 1)
                if (sub != null) Text(sub, color = Color.White.copy(alpha = 0.65f), fontSize = 10.sp, maxLines = 1)
            }
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Cursor, virtual mouse, pointer-mode buttons
// ---------------------------------------------------------------------------------------------

/** The PC's cursor as the tablet draws it: the image, its hotspot, in PC pixels. */
class CursorImage(val bitmap: ImageBitmap, val hotX: Int, val hotY: Int)

/**
 * The cursor drawn on the tablet in pointer / virtual mouse modes (the PC leaves its own out).
 * [image] is the PC's current cursor (its theme and shape), drawn at the picture's scale
 * ([scale] = tablet pixels per PC pixel); a plain arrow until the first one arrives.
 */
@Composable
fun BoxScope.LocalCursor(x: Float, y: Float, image: CursorImage?, scale: Float) {
    Canvas(Modifier.matchParentSize()) {
        val o = Offset(x * size.width, y * size.height)
        if (image != null) {
            val w = (image.bitmap.width * scale).roundToInt().coerceAtLeast(1)
            val h = (image.bitmap.height * scale).roundToInt().coerceAtLeast(1)
            drawImage(
                image.bitmap,
                dstOffset = IntOffset((o.x - image.hotX * scale).roundToInt(), (o.y - image.hotY * scale).roundToInt()),
                dstSize = IntSize(w, h),
            )
            return@Canvas
        }
        val s = 16.dp.toPx()
        // Classic arrow: tip at the hotspot.
        val p = Path().apply {
            moveTo(o.x, o.y)
            lineTo(o.x, o.y + s)
            lineTo(o.x + s * 0.28f, o.y + s * 0.74f)
            lineTo(o.x + s * 0.46f, o.y + s * 1.12f)
            lineTo(o.x + s * 0.6f, o.y + s * 1.05f)
            lineTo(o.x + s * 0.42f, o.y + s * 0.68f)
            lineTo(o.x + s * 0.75f, o.y + s * 0.68f)
            close()
        }
        drawPath(p, Color.White)
        drawPath(p, Color.Black, style = Stroke(width = 1.2.dp.toPx()))
    }
}

/**
 * Virtual mouse (touch mode option): a mouse on the screen. Dragging its body moves the cursor,
 * which sits just above its top-left corner; the top halves are the left / right buttons,
 * between them the wheel; the middle button is on the body. Fingers elsewhere still touch the
 * PC. [x], [y]: the cursor (0..1 of the picture).
 */
@Composable
fun BoxScope.VirtualMouse(
    x: Float, y: Float,
    onMove: (Float, Float) -> Unit,
    onButton: (Int, Boolean) -> Unit,
    onScroll: (Int) -> Unit,
    onClose: () -> Unit,
) {
    var box by remember { mutableStateOf(IntSize.Zero) }
    Box(Modifier.matchParentSize().onSizeChanged { box = it })
    if (box == IntSize.Zero) return
    val density = LocalDensity.current
    val tip = with(density) { Offset(TIP_DX.toPx(), TIP_DY.toPx()) }
    val latest by rememberUpdatedState(Offset(x, y))
    val shape = RoundedCornerShape(topStart = 64.dp, topEnd = 64.dp, bottomStart = 56.dp, bottomEnd = 56.dp)
    val line = Color(0xFF8A96A8)
    Box(
        Modifier.align(Alignment.TopStart)
            .offset { IntOffset((x * box.width + tip.x).roundToInt(), (y * box.height + tip.y).roundToInt()) }
            .size(150.dp, 180.dp),
    ) {
        Column(
            Modifier.matchParentSize().shadow(8.dp, shape).clip(shape).background(Color(0xF2E6EEFA))
                .border(1.5.dp, line, shape),
        ) {
            Row(Modifier.fillMaxWidth().height(84.dp)) {
                MouseKey(Modifier.weight(1f).fillMaxHeight()) { onButton(1, it) }
                Box(Modifier.width(1.5.dp).fillMaxHeight().background(line))
                Column(Modifier.width(34.dp).fillMaxHeight().padding(vertical = 10.dp), horizontalAlignment = Alignment.CenterHorizontally, verticalArrangement = Arrangement.spacedBy(4.dp)) {
                    WheelKey("▲") { onScroll(1) }
                    WheelKey("▼") { onScroll(-1) }
                }
                Box(Modifier.width(1.5.dp).fillMaxHeight().background(line))
                MouseKey(Modifier.weight(1f).fillMaxHeight()) { onButton(3, it) }
            }
            Box(Modifier.fillMaxWidth().height(1.5.dp).background(line))
            // Body: drag to move.
            Box(
                Modifier.fillMaxWidth().weight(1f).pointerInput(box) {
                    detectDragGestures { change, amount ->
                        change.consume()
                        val p = latest
                        onMove(
                            (p.x + amount.x / box.width).coerceIn(0f, 1f),
                            (p.y + amount.y / box.height).coerceIn(0f, 1f),
                        )
                    }
                },
                contentAlignment = Alignment.TopCenter,
            ) {
                Box(
                    Modifier.padding(top = 8.dp).size(28.dp, 22.dp).clip(RoundedCornerShape(7.dp))
                        .border(1.5.dp, line, RoundedCornerShape(7.dp))
                        .pointerInput(Unit) { detectTapGestures(onPress = { onButton(2, true); tryAwaitRelease(); onButton(2, false) }) },
                    contentAlignment = Alignment.Center,
                ) { Text("≡", color = Color(0xFF5A6678), fontSize = 13.sp) }
            }
        }
        Icon(
            Icons.Outlined.Close, contentDescription = null, tint = Color.White,
            modifier = Modifier.align(Alignment.TopEnd).offset(14.dp, (-6).dp).size(26.dp).clip(CircleShape)
                .background(Color(0xCC303236)).clickable { onClose() }.padding(4.dp),
        )
    }
}

private val TIP_DX: Dp = 14.dp
private val TIP_DY: Dp = (-4).dp

@Composable
private fun MouseKey(modifier: Modifier, onPress: (Boolean) -> Unit) {
    Box(modifier.pointerInput(Unit) {
        detectTapGestures(onPress = { onPress(true); tryAwaitRelease(); onPress(false) })
    })
}

@Composable
private fun WheelKey(label: String, onTap: () -> Unit) {
    Box(
        Modifier.size(26.dp, 28.dp).clip(RoundedCornerShape(8.dp)).border(1.5.dp, Color(0xFF8A96A8), RoundedCornerShape(8.dp))
            .pointerInput(Unit) { detectTapGestures { onTap() } },
        contentAlignment = Alignment.Center,
    ) { Text(label, color = Color(0xFF5A6678), fontSize = 10.sp) }
}

/**
 * Pointer mode: round left / right buttons at the bottom (hold one and move a finger on the
 * picture to drag) and a scroll strip on the side - drag along it to scroll.
 */
@Composable
fun BoxScope.PointerButtons(stripLeft: Boolean, onButton: (Int, Boolean) -> Unit, onScroll: (Int) -> Unit) {
    Row(Modifier.align(Alignment.BottomCenter).padding(bottom = 28.dp), horizontalArrangement = Arrangement.spacedBy(28.dp)) {
        RoundKey(left = true) { onButton(1, it) }
        RoundKey(left = false) { onButton(3, it) }
    }
    val density = LocalDensity.current
    val step = with(density) { 18.dp.toPx() }
    var rest by remember { mutableStateOf(0f) }
    Box(
        Modifier.align(if (stripLeft) Alignment.CenterStart else Alignment.CenterEnd)
            .padding(horizontal = 18.dp).size(40.dp, 170.dp)
            .clip(RoundedCornerShape(20.dp)).background(Color(0x99303236))
            .pointerInput(Unit) {
                detectDragGestures(onDragEnd = { rest = 0f }) { change, amount ->
                    change.consume()
                    rest += -amount.y / step
                    val n = rest.toInt()
                    if (n != 0) { rest -= n; onScroll(n) }
                }
            },
        contentAlignment = Alignment.Center,
    ) {
        Column(horizontalAlignment = Alignment.CenterHorizontally, verticalArrangement = Arrangement.spacedBy(6.dp)) {
            Text("▲", color = Accent, fontSize = 12.sp)
            Box(Modifier.size(6.dp).clip(CircleShape).background(Accent))
            Box(Modifier.size(6.dp).clip(CircleShape).background(Accent))
            Text("▼", color = Accent, fontSize = 12.sp)
        }
    }
}

@Composable
private fun RoundKey(left: Boolean, onPress: (Boolean) -> Unit) {
    var down by remember { mutableStateOf(false) }
    Box(
        Modifier.size(64.dp).shadow(4.dp, CircleShape).clip(CircleShape)
            .background(if (down) Accent.copy(alpha = 0.85f) else Color(0xB3303236))
            .pointerInput(Unit) {
                detectTapGestures(onPress = {
                    down = true; onPress(true)
                    tryAwaitRelease()
                    down = false; onPress(false)
                })
            },
        contentAlignment = Alignment.Center,
    ) {
        // A small mouse with the pressed half lit.
        Canvas(Modifier.size(20.dp, 28.dp)) {
            val r = CornerRadius(size.width / 2, size.width / 2)
            drawRoundRect(Color.White, style = Stroke(1.6.dp.toPx()), cornerRadius = r)
            val half = Size(size.width / 2 - 3.dp.toPx(), size.height * 0.38f)
            val x = if (left) 2.5.dp.toPx() else size.width / 2 + 0.5.dp.toPx()
            drawRoundRect(Accent, Offset(x, 2.5.dp.toPx()), half, CornerRadius(4.dp.toPx(), 4.dp.toPx()))
        }
    }
}
