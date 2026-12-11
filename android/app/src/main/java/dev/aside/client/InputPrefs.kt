package dev.aside.client

import android.content.Context

/** How fingers on the picture act on the PC (panel -> Controls; design §9.7). */
enum class InputMode {
    /** Fingers touch the PC's screen where they land (multi-touch); optional virtual mouse. */
    TOUCH,
    /** Pointer mode: the whole screen is a touchpad moving a cursor drawn on the tablet. */
    TRACKPAD,
}

/** Which edge the floating ball and side rail sit on (HIDDEN: no ball; Back still exits). */
enum class BarSide { RIGHT, LEFT, HIDDEN }

object InputPrefs {
    private fun prefs(context: Context) = context.getSharedPreferences("input", Context.MODE_PRIVATE)

    fun mode(context: Context): InputMode = runCatching { InputMode.valueOf(prefs(context).getString("mode", null) ?: "TOUCH") }.getOrDefault(InputMode.TOUCH)
    fun setMode(context: Context, m: InputMode) = prefs(context).edit().putString("mode", m.name).apply()

    /** Touch mode: show the virtual mouse. */
    fun virtualMouse(context: Context) = prefs(context).getBoolean("virtualMouse", false)
    fun setVirtualMouse(context: Context, v: Boolean) = prefs(context).edit().putBoolean("virtualMouse", v).apply()

    /** Touch mode (mutually exclusive with virtual mouse): restore the PC cursor on the next physical mouse move. */
    fun detachTouch(context: Context) = prefs(context).getBoolean("detachTouch", false)
    fun setDetachTouch(context: Context, v: Boolean) = prefs(context).edit().putBoolean("detachTouch", v).apply()

    /** Trackpad mode: cursor travel per finger travel (1 = the same distance on screen). */
    fun trackpadSpeed(context: Context) = prefs(context).getFloat("trackpadSpeed", 1.5f)
    fun setTrackpadSpeed(context: Context, v: Float) = prefs(context).edit().putFloat("trackpadSpeed", v).apply()

    fun barSide(context: Context): BarSide = runCatching { BarSide.valueOf(prefs(context).getString("barSide", null) ?: "RIGHT") }.getOrDefault(BarSide.RIGHT)
    fun setBarSide(context: Context, s: BarSide) = prefs(context).edit().putString("barSide", s.name).apply()

    /** The floating ball's height on its edge (0 = top, 1 = bottom); its edge is [barSide]. */
    fun ballY(context: Context) = prefs(context).getFloat("ballY", 0.3f)
    fun setBallY(context: Context, v: Float) = prefs(context).edit().putFloat("ballY", v).apply()
}
