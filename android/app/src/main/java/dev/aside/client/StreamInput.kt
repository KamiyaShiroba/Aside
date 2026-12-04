package dev.aside.client

import android.os.SystemClock
import android.view.InputDevice
import android.view.KeyEvent
import android.view.MotionEvent
import android.view.View
import kotlin.math.roundToInt

/**
 * Turns touch, pen, mouse and keyboard events on the stream view into input for the PC
 * (aside-client encodes them; protocol-v1 §5.3, input format = aside_proto::input).
 * Coordinates are normalised to the view, which shows exactly the video frame.
 */
class StreamInput(private val view: View, private val allowed: () -> Boolean) {
    /** What fingers do (touch / pointer); pen, keyboard and touchpad are unaffected. */
    @Volatile
    var mode = InputMode.TOUCH
        set(v) {
            if (field == v) return
            cancelFingers()
            field = v
        }

    /** Trackpad mode speed (InputPrefs). */
    @Volatile
    var trackpadSpeed = 1.5f

    /** Where the tablet-drawn cursor is (0..1 of the picture), for pointer / virtual mouse. */
    var onCursor: ((Float, Float) -> Unit)? = null
    /**
     * The keyboard panel's input-method box (design §9.10) while its page is open: it keeps
     * the focus (touching the picture doesn't take it), gets the soft keyboard's key events
     * first, and starts over when the user touches or clicks on the PC.
     */
    @Volatile
    var ime: ImeSink? = null
    private var cursorX = 0.5f
    private var cursorY = 0.5f
    /** When the pen was last in range: fingers are ignored meanwhile (palm rejection). */
    private var penSeenAt = 0L
    /** Finger contacts currently down on the PC (cancelled when the pen shows up). */
    private val fingers = HashSet<Int>()

    fun attach() {
        view.isFocusable = true
        view.isFocusableInTouchMode = true
        view.setOnTouchListener { _, e -> onMotion(e); true }
        view.setOnGenericMotionListener { _, e -> onMotion(e); true }
        // Touchpad / mouse: captured (raw relative movement, no tablet cursor), like Moonlight.
        view.setOnCapturedPointerListener { _, e -> captured(e); Native.inputFlush(); true }
        view.viewTreeObserver.addOnWindowFocusChangeListener { focused -> if (focused) capturePointer() }
        view.pointerIcon = android.view.PointerIcon.getSystemIcon(view.context, android.view.PointerIcon.TYPE_NULL)
        view.requestFocus()
        view.post { capturePointer() }
        // Keys arrive through MainActivity and KeyService (which sees system shortcuts first).
        active = this
        // Edge swipes (back / app switch) over the picture go to the PC, not the system.
        // Android caps the excluded height per edge; three-finger gestures (e.g. Xiaomi's
        // screenshot) can't be excluded by apps at all - only switched off in system settings.
        view.addOnLayoutChangeListener { v, l, t, r, b, _, _, _, _ ->
            v.systemGestureExclusionRects = listOf(android.graphics.Rect(0, 0, r - l, b - t))
        }
    }

    /** Takes the focus back (keys, captured touchpad) after the keyboard panel's text box had it. */
    fun focus() {
        view.requestFocus()
        capturePointer()
    }

    fun detach() {
        if (active === this) active = null
        runCatching { view.releasePointerCapture() }
    }

    /** Capture the pointer when a touchpad or mouse is connected (keyboard covers). */
    private fun capturePointer() {
        val has = InputDevice.getDeviceIds().any { id ->
            val d = InputDevice.getDevice(id) ?: return@any false
            d.supportsSource(InputDevice.SOURCE_TOUCHPAD) || (d.supportsSource(InputDevice.SOURCE_MOUSE) && !d.supportsSource(InputDevice.SOURCE_TOUCHSCREEN))
        }
        if (!has || !view.hasWindowFocus() || ime != null) return
        // Captured events go to the focused view only: make sure that's us (an overlay button
        // can take focus, and then the touchpad seemed dead).
        view.requestFocus()
        if (!view.hasPointerCapture()) view.requestPointerCapture()
        android.util.Log.i("aside", "pointer capture requested (focused ${view.isFocused}, captured ${view.hasPointerCapture()})")
    }

    private fun nx(x: Float) = (x / view.width.coerceAtLeast(1)).coerceIn(0f, 1f)
    private fun ny(y: Float) = (y / view.height.coerceAtLeast(1)).coerceIn(0f, 1f)

    private fun onMotion(e: MotionEvent) {
        // Touching the picture takes focus back (captured touchpad events follow focus).
        if (e.actionMasked == MotionEvent.ACTION_DOWN) {
            ime?.let { s -> view.post { s.reset() } }
            if (!view.isFocused && ime == null) {
                view.requestFocus()
                capturePointer()
            }
        }
        if (!allowed()) return
        val tool = e.getToolType(e.actionIndex.coerceAtMost(e.pointerCount - 1))
        when {
            tool == MotionEvent.TOOL_TYPE_STYLUS || tool == MotionEvent.TOOL_TYPE_ERASER -> pen(e)
            // Mice, and touchpads (keyboard covers): Android drives a pointer with them and
            // reports "finger" tool type, but they are not touches on the picture.
            tool == MotionEvent.TOOL_TYPE_MOUSE || e.isFromSource(InputDevice.SOURCE_MOUSE) || e.isFromSource(InputDevice.SOURCE_TOUCHPAD) -> mouse(e)
            else -> touch(e)
        }
        // Everything from this dispatch (all fingers, batched pen samples) in one datagram.
        Native.inputFlush()
    }

    // ---- fingers ----

    private fun touch(e: MotionEvent) {
        when (mode) {
            InputMode.TRACKPAD -> return trackpadFingers(e)
            InputMode.TOUCH -> {}
        }
        if (penActive()) {
            cancelFingers()
            return
        }
        // Three or more fingers: usually a system gesture (Xiaomi's three-finger screenshot).
        // Let go of everything on the PC and ignore this touch until all fingers lift.
        if (e.actionMasked == MotionEvent.ACTION_POINTER_DOWN && e.pointerCount >= 3) {
            cancelFingers()
            fingersIgnored = true
        }
        if (fingersIgnored) {
            if (e.actionMasked == MotionEvent.ACTION_UP || e.actionMasked == MotionEvent.ACTION_CANCEL) fingersIgnored = false
            return
        }
        when (e.actionMasked) {
            MotionEvent.ACTION_DOWN, MotionEvent.ACTION_POINTER_DOWN -> {
                val i = e.actionIndex
                fingers += e.getPointerId(i)
                sendTouch(TOUCH_DOWN, e, i)
            }
            MotionEvent.ACTION_UP, MotionEvent.ACTION_POINTER_UP -> {
                val i = e.actionIndex
                fingers -= e.getPointerId(i)
                // A cancelled pointer (the system took it) is a cancel, not a lift.
                sendTouch(if (e.flags and MotionEvent.FLAG_CANCELED != 0) TOUCH_CANCEL else TOUCH_UP, e, i)
            }
            MotionEvent.ACTION_MOVE -> for (i in 0 until e.pointerCount) {
                if (e.getPointerId(i) in fingers) sendTouch(TOUCH_MOVE, e, i)
            }
            MotionEvent.ACTION_CANCEL -> cancelFingers()
        }
    }

    private fun sendTouch(type: Int, e: MotionEvent, i: Int) {
        val w = view.width.coerceAtLeast(1).toFloat()
        Native.inputTouch(
            type, e.getPointerId(i), nx(e.getX(i)), ny(e.getY(i)), e.getPressure(i).coerceIn(0f, 1f),
            e.getTouchMajor(i) / w, e.getTouchMinor(i) / w, degrees(e.getOrientation(i)),
        )
    }

    private var fingersIgnored = false

    private fun cancelFingers() {
        if (fingers.isEmpty()) return
        fingers.clear()
        Native.inputTouch(TOUCH_CANCEL_ALL, 0, 0f, 0f, 0f, 0f, 0f, -1)
    }

    // ---- trackpad / mouse modes (fingers drive a cursor) ----

    private fun moveCursorTo(x: Float, y: Float) {
        cursorX = x.coerceIn(0f, 1f)
        cursorY = y.coerceIn(0f, 1f)
        // Absolute positions computed here: the tablet-drawn cursor and the PC's stay in step
        // (no Windows pointer acceleration), and the cursor stays on this screen.
        Native.inputMouseMove(cursorX, cursorY)
        onCursor?.invoke(cursorX, cursorY)
    }

    private var tpLastX = 0f
    private var tpLastY = 0f
    private var tpDownAt = 0L
    private var tpMoved = 0f
    private var tpMaxFingers = 0
    private var tpLastTapAt = 0L
    private var tpDragging = false
    private var tpScrollRest = 0f

    private fun trackpadFingers(e: MotionEvent) {
        val x = e.getX(0)
        val y = e.getY(0)
        when (e.actionMasked) {
            MotionEvent.ACTION_DOWN -> {
                tpLastX = x; tpLastY = y
                val now = SystemClock.uptimeMillis()
                // Tap, then touch again and move: drag with the left button held.
                if (now - tpLastTapAt < DOUBLE_TAP_MS) {
                    tpDragging = true
                    Native.inputMouseButton(1, true)
                }
                tpDownAt = now
                tpMoved = 0f
                tpMaxFingers = 1
            }
            MotionEvent.ACTION_POINTER_DOWN, MotionEvent.ACTION_POINTER_UP -> {
                tpLastX = x; tpLastY = y
                tpMaxFingers = maxOf(tpMaxFingers, e.pointerCount)
            }
            MotionEvent.ACTION_MOVE -> {
                val dx = x - tpLastX
                val dy = y - tpLastY
                tpLastX = x; tpLastY = y
                tpMoved += kotlin.math.abs(dx) + kotlin.math.abs(dy)
                if (e.pointerCount >= 2) {
                    tpScrollRest += -dy * FINGER_SCROLL
                    val v = tpScrollRest.toInt()
                    tpScrollRest -= v
                    if (v != 0) Native.inputScroll(v, 0)
                } else {
                    val w = view.width.coerceAtLeast(1)
                    val h = view.height.coerceAtLeast(1)
                    moveCursorTo(cursorX + dx / w * trackpadSpeed, cursorY + dy / h * trackpadSpeed)
                }
            }
            MotionEvent.ACTION_UP, MotionEvent.ACTION_CANCEL -> {
                if (tpDragging) {
                    tpDragging = false
                    Native.inputMouseButton(1, false)
                } else if (e.actionMasked == MotionEvent.ACTION_UP && SystemClock.uptimeMillis() - tpDownAt < TAP_MS && tpMoved < TAP_SLOP_PX) {
                    val button = if (tpMaxFingers >= 2) 3 else 1
                    Native.inputMouseButton(button, true)
                    Native.inputMouseButton(button, false)
                    if (button == 1) tpLastTapAt = SystemClock.uptimeMillis()
                }
            }
        }
    }

    /** Virtual mouse: put the cursor at (x, y) (0..1 of the picture). */
    fun cursorTo(x: Float, y: Float) {
        if (!allowed()) return
        moveCursorTo(x, y)
        Native.inputFlush()
    }

    /** Floating mouse buttons (virtual mouse, pointer mode). */
    fun mouseButton(button: Int, down: Boolean) {
        if (!allowed()) return
        Native.inputMouseButton(button, down)
        Native.inputFlush()
    }

    fun scroll(notches: Int) {
        if (!allowed()) return
        Native.inputScroll(notches * 120, 0)
        Native.inputFlush()
    }

    /** A key combination, e.g. Win+D from the side bar: press in order, release in reverse. */
    fun combo(vararg vks: Int) {
        if (!allowed()) return
        for (k in vks) Native.inputKey(k, true, 0)
        for (k in vks.reversed()) Native.inputKey(k, false, 0)
        Native.inputFlush()
    }

    // ---- pen ----

    private fun penActive() = SystemClock.uptimeMillis() - penSeenAt < PALM_GRACE_MS

    private fun pen(e: MotionEvent) {
        penSeenAt = SystemClock.uptimeMillis()
        cancelFingers()
        val type = when (e.actionMasked) {
            MotionEvent.ACTION_DOWN, MotionEvent.ACTION_POINTER_DOWN -> TOUCH_DOWN
            MotionEvent.ACTION_UP, MotionEvent.ACTION_POINTER_UP -> TOUCH_UP
            MotionEvent.ACTION_MOVE -> TOUCH_MOVE
            MotionEvent.ACTION_HOVER_ENTER, MotionEvent.ACTION_HOVER_MOVE -> TOUCH_HOVER
            MotionEvent.ACTION_HOVER_EXIT -> TOUCH_HOVER_LEAVE
            MotionEvent.ACTION_CANCEL -> TOUCH_CANCEL
            MotionEvent.ACTION_BUTTON_PRESS, MotionEvent.ACTION_BUTTON_RELEASE -> TOUCH_BUTTON_ONLY
            else -> return
        }
        val i = e.actionIndex.coerceAtMost(e.pointerCount - 1)
        val tool = if (e.getToolType(i) == MotionEvent.TOOL_TYPE_ERASER || eraserHeld) PEN_ERASER else PEN_TIP
        var buttons = if (barrelHeld) 1 else 0
        if (e.buttonState and MotionEvent.BUTTON_STYLUS_PRIMARY != 0) buttons = buttons or 1
        if (e.buttonState and MotionEvent.BUTTON_STYLUS_SECONDARY != 0) buttons = buttons or 2
        if (e.buttonState != lastPenButtons) {
            android.util.Log.i("aside", "pen buttonState ${Integer.toHexString(lastPenButtons)} -> ${Integer.toHexString(e.buttonState)} (action ${MotionEvent.actionToString(e.actionMasked)}, tool ${e.getToolType(i)})")
            lastPenButtons = e.buttonState
        }
        val contact = type == TOUCH_DOWN || type == TOUCH_MOVE
        // Only the newest sample per dispatch, like Moonlight: Windows smooths strokes itself, and
        // every extra sample is uplink traffic competing with the video.
        Native.inputPen(
            type, tool, buttons, nx(e.getX(i)), ny(e.getY(i)),
            if (contact) pressure(e.getPressure(i)) else 0f,
            degrees(e.getAxisValue(MotionEvent.AXIS_ORIENTATION, i)),
            tiltDegrees(e.getAxisValue(MotionEvent.AXIS_TILT, i)),
        )
    }

    /** Pressure curve (design §9.2): identity for now; a setting later. */
    private fun pressure(p: Float) = p.coerceIn(0f, 1f)

    private var lastPenButtons = 0

    // ---- mouse ----

    private var mouseButtons = 0
    private var lastAbsX = Float.NaN
    private var lastAbsY = Float.NaN

    private fun mouse(e: MotionEvent) {
        // Touchpad two-finger swipe (Android 14+): the system reports it as a gesture on the
        // pointer, not as wheel events.
        if (android.os.Build.VERSION.SDK_INT >= 34 && e.classification == MotionEvent.CLASSIFICATION_TWO_FINGER_SWIPE) {
            if (e.actionMasked == MotionEvent.ACTION_MOVE) {
                val v = (e.getAxisValue(MotionEvent.AXIS_GESTURE_SCROLL_Y_DISTANCE) * TOUCHPAD_SCROLL).roundToInt()
                val h = (-e.getAxisValue(MotionEvent.AXIS_GESTURE_SCROLL_X_DISTANCE) * TOUCHPAD_SCROLL).roundToInt()
                if (v != 0 || h != 0) Native.inputScroll(v, h)
            }
            return
        }
        when (e.actionMasked) {
            MotionEvent.ACTION_SCROLL -> {
                val v = (e.getAxisValue(MotionEvent.AXIS_VSCROLL) * 120).roundToInt()
                val h = (e.getAxisValue(MotionEvent.AXIS_HSCROLL) * 120).roundToInt()
                Native.inputScroll(v, h)
                return
            }
            else -> {
                // Only real movement: Android repeats the pointer's (unchanged) position now and
                // then, and forwarding that kept snapping the PC's own mouse back about once a
                // second after the tablet's touchpad / mouse was left alone.
                if (e.x != lastAbsX || e.y != lastAbsY) {
                    lastAbsX = e.x
                    lastAbsY = e.y
                    Native.inputMouseMove(nx(e.x), ny(e.y))
                }
            }
        }
        // Buttons: compare with what the PC has.
        val now = e.buttonState
        for ((bit, button) in MOUSE_BUTTONS) {
            val was = mouseButtons and bit != 0
            val isDown = now and bit != 0
            if (was != isDown) Native.inputMouseButton(button, isDown)
        }
        mouseButtons = now
    }

    // ---- captured touchpad / mouse ----

    private var scrollRest = 0f
    // Captured touchpad: finger positions on the pad (it reports absolute positions, not motion).
    private var padX = 0f
    private var padY = 0f
    private var padDownAt = 0L
    private var padMoved = 0f
    private var padMaxFingers = 0

    private var loggedCapture = false

    private fun captured(e: MotionEvent) {
        if (!loggedCapture) {
            loggedCapture = true
            android.util.Log.i("aside", "captured pointer event: source ${Integer.toHexString(e.source)} action ${MotionEvent.actionToString(e.actionMasked)} pointers ${e.pointerCount} x ${e.x} y ${e.y} relX ${e.getAxisValue(MotionEvent.AXIS_RELATIVE_X)}")
        }
        if (!allowed()) return
        if (e.isFromSource(InputDevice.SOURCE_TOUCHPAD)) touchpad(e) else relativeMouse(e)
        // Physical buttons (mouse, clicky touchpad); a two-finger press is a right click.
        var now = e.buttonState
        if (e.isFromSource(InputDevice.SOURCE_TOUCHPAD) && e.pointerCount >= 2 && now and MotionEvent.BUTTON_PRIMARY != 0) {
            now = (now and MotionEvent.BUTTON_PRIMARY.inv()) or MotionEvent.BUTTON_SECONDARY
        }
        for ((bit, button) in MOUSE_BUTTONS) {
            val was = mouseButtons and bit != 0
            val isDown = now and bit != 0
            if (was != isDown) Native.inputMouseButton(button, isDown)
        }
        mouseButtons = now
    }

    private fun relativeMouse(e: MotionEvent) {
        if (e.actionMasked == MotionEvent.ACTION_SCROLL) {
            Native.inputScroll((e.getAxisValue(MotionEvent.AXIS_VSCROLL) * 120).roundToInt(), (e.getAxisValue(MotionEvent.AXIS_HSCROLL) * 120).roundToInt())
            return
        }
        // Captured mouse: x / y are the movement (batched samples included).
        var dx = e.x
        var dy = e.y
        for (h in 0 until e.historySize) {
            dx += e.getHistoricalX(h)
            dy += e.getHistoricalY(h)
        }
        if (dx != 0f || dy != 0f) Native.inputMouseRel(dx.roundToInt(), dy.roundToInt())
    }

    private fun touchpad(e: MotionEvent) {
        val x = e.getX(0)
        val y = e.getY(0)
        when (e.actionMasked) {
            MotionEvent.ACTION_DOWN -> {
                padX = x; padY = y
                padDownAt = SystemClock.uptimeMillis()
                padMoved = 0f
                padMaxFingers = 1
            }
            MotionEvent.ACTION_POINTER_DOWN, MotionEvent.ACTION_POINTER_UP -> {
                // Finger count changed: restart from the first finger's position (no jump).
                padX = x; padY = y
                padMaxFingers = maxOf(padMaxFingers, e.pointerCount)
            }
            MotionEvent.ACTION_MOVE -> {
                val dx = x - padX
                val dy = y - padY
                padX = x; padY = y
                padMoved += kotlin.math.abs(dx) + kotlin.math.abs(dy)
                if (e.pointerCount >= 2) {
                    // Two fingers: scroll (fraction kept for smooth slow scrolls).
                    scrollRest += -dy * TOUCHPAD_SCROLL
                    val v = scrollRest.toInt()
                    scrollRest -= v
                    if (v != 0) Native.inputScroll(v, 0)
                } else {
                    val mx = (dx * TOUCHPAD_SPEED).roundToInt()
                    val my = (dy * TOUCHPAD_SPEED).roundToInt()
                    if (mx != 0 || my != 0) Native.inputMouseRel(mx, my)
                }
            }
            MotionEvent.ACTION_UP -> {
                // Tap to click: one finger = left, two = right (a captured touchpad gets no taps
                // from the system).
                val quick = SystemClock.uptimeMillis() - padDownAt < TAP_MS
                if (quick && padMoved < TAP_SLOP && e.buttonState == 0) {
                    val button = if (padMaxFingers >= 2) 3 else 1
                    Native.inputMouseButton(button, true)
                    Native.inputMouseButton(button, false)
                }
            }
        }
    }

    // ---- pen buttons ----

    private fun penButton(action: PenAction, down: Boolean) {
        when (action) {
            PenAction.ERASER_HOLD -> eraserHeld = down
            PenAction.BARREL_HOLD -> barrelHeld = down
            PenAction.RIGHT_CLICK -> Native.inputMouseButton(3, down)
            PenAction.UNDO -> if (down) shortcut(VK_CONTROL, 0x5A)
            PenAction.REDO -> if (down) shortcut(VK_CONTROL, 0x59)
            PenAction.PASS_THROUGH, PenAction.NONE -> {}
        }
    }

    private fun shortcut(modifier: Int, key: Int) {
        Native.inputKey(modifier, true, 0x02)
        Native.inputKey(key, true, 0x02)
        Native.inputKey(key, false, 0x02)
        Native.inputKey(modifier, false, 0)
    }

    // ---- keyboard ----

    /** Pen buttons mapped to "hold" actions (PenButtons settings). */
    private var eraserHeld = false
    private var barrelHeld = false

    /** Keys from MainActivity / KeyService. Returns true when the key went to the PC. */
    fun handleKey(e: KeyEvent): Boolean = onKey(e).also { if (it) Native.inputFlush() }

    private fun onKey(e: KeyEvent): Boolean {
        if (!allowed()) return false
        val sink = ime
        if (sink != null && (e.flags and KeyEvent.FLAG_SOFT_KEYBOARD != 0 || e.deviceId == android.view.KeyCharacterMap.VIRTUAL_KEYBOARD)) {
            if (sink.softKey(e)) return true
        } else if (sink != null && e.action == KeyEvent.ACTION_UP) {
            // A hardware key moved the PC's caret or did something else: start over.
            view.post { sink.reset() }
        }
        PenButton.of(e)?.let { b ->
            val action = PenButtons.action(view.context, b)
            if (action != PenAction.PASS_THROUGH) {
                if (e.repeatCount == 0) penButton(action, e.action == KeyEvent.ACTION_DOWN)
                return true
            }
        }
        // Xiaomi keyboard covers send their Esc key as BACK (scan code 1): that one is Esc.
        val keyboardEsc = e.keyCode == KeyEvent.KEYCODE_BACK && e.scanCode == 1 && e.device?.isVirtual == false
        // System navigation (gesture back, home) stays on the tablet.
        if (!keyboardEsc && (e.keyCode == KeyEvent.KEYCODE_BACK || e.keyCode == KeyEvent.KEYCODE_HOME)) return false
        val vk = if (keyboardEsc) 0x1B else KeyMap.vk(e.keyCode)
        if (vk == null) {
            // Unknown keys (pen buttons arrive like this on some tablets): log to learn them.
            android.util.Log.i("aside", "unmapped key ${KeyEvent.keyCodeToString(e.keyCode)} (${e.keyCode}) action ${e.action} source ${Integer.toHexString(e.source)} device ${e.device?.name}")
            return false
        }
        if (e.action == KeyEvent.ACTION_MULTIPLE) return false
        var mods = 0
        if (e.isShiftPressed) mods = mods or 0x01
        if (e.isCtrlPressed) mods = mods or 0x02
        if (e.isAltPressed) mods = mods or 0x04
        if (e.isMetaPressed) mods = mods or 0x08
        // Android repeats held keys; Windows (and the PC side) repeat on their own.
        if (e.action == KeyEvent.ACTION_DOWN && e.repeatCount > 0) return true
        Native.inputKey(vk, e.action == KeyEvent.ACTION_DOWN, mods)
        return true
    }

    companion object {
        const val TOUCH_HOVER = 0
        const val TOUCH_DOWN = 1
        const val TOUCH_UP = 2
        const val TOUCH_MOVE = 3
        const val TOUCH_CANCEL = 4
        const val TOUCH_BUTTON_ONLY = 5
        const val TOUCH_HOVER_LEAVE = 6
        const val TOUCH_CANCEL_ALL = 7
        const val PEN_TIP = 1
        const val PEN_ERASER = 2
        const val VK_CONTROL = 0x11

        /** The stream view taking input now (keys are routed here from outside the view). */
        @Volatile
        var active: StreamInput? = null
        /** Fingers stay ignored this long after the pen leaves (a hand resting while writing). */
        const val PALM_GRACE_MS = 400L
        /** Touchpad scroll: wheel units (1/120 notch) per unit of finger travel. */
        const val TOUCHPAD_SCROLL = 2.5f
        /** Touchpad pointer speed: PC mouse units per touchpad unit (then x the PC's trackpad speed). */
        const val TOUCHPAD_SPEED = 1.0f
        /** A touchpad touch shorter than this, moving less than TAP_SLOP, is a click. */
        const val TAP_MS = 180L
        const val TAP_SLOP = 12f
        /** Trackpad mode on the touchscreen: tap / double-tap timing and slop in screen pixels. */
        const val DOUBLE_TAP_MS = 250L
        const val TAP_SLOP_PX = 24f
        /** Two-finger scroll on the touchscreen: wheel units per pixel. */
        const val FINGER_SCROLL = 1.2f

        private val MOUSE_BUTTONS = listOf(
            MotionEvent.BUTTON_PRIMARY to 1,
            MotionEvent.BUTTON_TERTIARY to 2,
            MotionEvent.BUTTON_SECONDARY to 3,
            MotionEvent.BUTTON_BACK to 4,
            MotionEvent.BUTTON_FORWARD to 5,
        )

        /** Radians (Android) -> 0..359 degrees clockwise from up; -1 when unknown. */
        fun degrees(rad: Float): Int {
            if (rad.isNaN()) return -1
            val d = Math.toDegrees(rad.toDouble()).roundToInt()
            return ((d % 360) + 360) % 360
        }

        fun tiltDegrees(rad: Float): Int = if (rad.isNaN() || rad <= 0f) -1 else Math.toDegrees(rad.toDouble()).roundToInt().coerceIn(0, 90)
    }
}

/** Android key codes -> Windows virtual-key codes (US layout positions). */
object KeyMap {
    private val map: Map<Int, Int> = buildMap {
        for (i in 0..25) put(KeyEvent.KEYCODE_A + i, 0x41 + i)
        for (i in 0..9) put(KeyEvent.KEYCODE_0 + i, 0x30 + i)
        for (i in 0..11) put(KeyEvent.KEYCODE_F1 + i, 0x70 + i)
        for (i in 0..9) put(KeyEvent.KEYCODE_NUMPAD_0 + i, 0x60 + i)
        put(KeyEvent.KEYCODE_ENTER, 0x0D); put(KeyEvent.KEYCODE_NUMPAD_ENTER, 0x0D)
        put(KeyEvent.KEYCODE_ESCAPE, 0x1B); put(KeyEvent.KEYCODE_DEL, 0x08); put(KeyEvent.KEYCODE_FORWARD_DEL, 0x2E)
        put(KeyEvent.KEYCODE_TAB, 0x09); put(KeyEvent.KEYCODE_SPACE, 0x20)
        put(KeyEvent.KEYCODE_DPAD_LEFT, 0x25); put(KeyEvent.KEYCODE_DPAD_UP, 0x26)
        put(KeyEvent.KEYCODE_DPAD_RIGHT, 0x27); put(KeyEvent.KEYCODE_DPAD_DOWN, 0x28)
        put(KeyEvent.KEYCODE_PAGE_UP, 0x21); put(KeyEvent.KEYCODE_PAGE_DOWN, 0x22)
        put(KeyEvent.KEYCODE_MOVE_HOME, 0x24); put(KeyEvent.KEYCODE_MOVE_END, 0x23); put(KeyEvent.KEYCODE_INSERT, 0x2D)
        put(KeyEvent.KEYCODE_SHIFT_LEFT, 0xA0); put(KeyEvent.KEYCODE_SHIFT_RIGHT, 0xA1)
        put(KeyEvent.KEYCODE_CTRL_LEFT, 0xA2); put(KeyEvent.KEYCODE_CTRL_RIGHT, 0xA3)
        put(KeyEvent.KEYCODE_ALT_LEFT, 0xA4); put(KeyEvent.KEYCODE_ALT_RIGHT, 0xA5)
        put(KeyEvent.KEYCODE_META_LEFT, 0x5B); put(KeyEvent.KEYCODE_META_RIGHT, 0x5C)
        put(KeyEvent.KEYCODE_CAPS_LOCK, 0x14); put(KeyEvent.KEYCODE_NUM_LOCK, 0x90); put(KeyEvent.KEYCODE_SCROLL_LOCK, 0x91)
        put(KeyEvent.KEYCODE_SYSRQ, 0x2C); put(KeyEvent.KEYCODE_BREAK, 0x13); put(KeyEvent.KEYCODE_MENU, 0x5D)
        put(KeyEvent.KEYCODE_MINUS, 0xBD); put(KeyEvent.KEYCODE_EQUALS, 0xBB)
        put(KeyEvent.KEYCODE_LEFT_BRACKET, 0xDB); put(KeyEvent.KEYCODE_RIGHT_BRACKET, 0xDD); put(KeyEvent.KEYCODE_BACKSLASH, 0xDC)
        put(KeyEvent.KEYCODE_SEMICOLON, 0xBA); put(KeyEvent.KEYCODE_APOSTROPHE, 0xDE); put(KeyEvent.KEYCODE_GRAVE, 0xC0)
        put(KeyEvent.KEYCODE_COMMA, 0xBC); put(KeyEvent.KEYCODE_PERIOD, 0xBE); put(KeyEvent.KEYCODE_SLASH, 0xBF)
        put(KeyEvent.KEYCODE_NUMPAD_ADD, 0x6B); put(KeyEvent.KEYCODE_NUMPAD_SUBTRACT, 0x6D)
        put(KeyEvent.KEYCODE_NUMPAD_MULTIPLY, 0x6A); put(KeyEvent.KEYCODE_NUMPAD_DIVIDE, 0x6F); put(KeyEvent.KEYCODE_NUMPAD_DOT, 0x6E)
        put(KeyEvent.KEYCODE_VOLUME_MUTE, 0xAD)
        put(KeyEvent.KEYCODE_MEDIA_PLAY_PAUSE, 0xB3); put(KeyEvent.KEYCODE_MEDIA_NEXT, 0xB0); put(KeyEvent.KEYCODE_MEDIA_PREVIOUS, 0xB1)
    }

    fun vk(keyCode: Int): Int? = map[keyCode]
}
