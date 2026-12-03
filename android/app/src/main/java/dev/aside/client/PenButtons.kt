package dev.aside.client

import android.content.Context
import android.view.InputDevice
import android.view.KeyEvent

/** What a pen button does on the PC (Settings -> Pen buttons). */
enum class PenAction {
    /** While held, the pen erases (eraser end). */
    ERASER_HOLD,
    /** While held, the pen's barrel button is down (Windows: tap = right click). */
    BARREL_HOLD,
    RIGHT_CLICK,
    UNDO,
    REDO,
    /** Send the key the pen reports (Page Up / Page Down on Xiaomi pens). */
    PASS_THROUGH,
    NONE,
}

/** Which pen button a key event is, if any. */
enum class PenButton(val prefKey: String, val default: PenAction) {
    UPPER("penUpper", PenAction.ERASER_HOLD),
    LOWER("penLower", PenAction.BARREL_HOLD),
    SEPARATE("penSeparate", PenAction.UNDO);

    companion object {
        /**
         * Xiaomi Focus Pen: lower = PAGE_DOWN, upper = PAGE_UP, separate = 193 (the system keeps
         * that one for its own shortcut unless switched off there). Only keys from the pen
         * itself count: a keyboard's Page Up / Down stays a key.
         */
        fun of(e: KeyEvent): PenButton? {
            if (!fromPen(e)) return null
            return when (e.keyCode) {
                KeyEvent.KEYCODE_PAGE_UP -> UPPER
                KeyEvent.KEYCODE_PAGE_DOWN -> LOWER
                193, KeyEvent.KEYCODE_STYLUS_BUTTON_PRIMARY, KeyEvent.KEYCODE_STYLUS_BUTTON_TAIL -> SEPARATE
                else -> null
            }
        }

        private fun fromPen(e: KeyEvent): Boolean {
            val d = e.device ?: return false
            return d.supportsSource(InputDevice.SOURCE_STYLUS) || d.name.contains("pen", ignoreCase = true) || d.name.contains("stylus", ignoreCase = true)
        }
    }
}

object PenButtons {
    private fun prefs(context: Context) = context.getSharedPreferences("pen", Context.MODE_PRIVATE)

    fun action(context: Context, b: PenButton): PenAction =
        runCatching { PenAction.valueOf(prefs(context).getString(b.prefKey, null) ?: b.default.name) }.getOrDefault(b.default)

    fun set(context: Context, b: PenButton, a: PenAction) = prefs(context).edit().putString(b.prefKey, a.name).apply()
}
