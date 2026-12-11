package dev.aside.client

import android.annotation.SuppressLint
import android.content.Context
import android.os.Build
import android.provider.Settings
import java.security.MessageDigest

/** The Rust core (host/crates/aside-client), built into libaside_client.so. */
object Native {
    init {
        System.loadLibrary("aside_client")
    }

    @Volatile private var ready = false

    /** Loads the core with this device's identity. Safe to call more than once. */
    fun start(context: Context) {
        if (ready) return
        synchronized(this) {
            if (ready) return
            val app = context.packageManager.getPackageInfo(context.packageName, 0).versionName ?: "0"
            init(context.filesDir.resolve("identity").absolutePath, deviceId(context), deviceName(context), app)
            ready = true
        }
    }

    /** Stable per-device id (design §4.2): SHA-256 of ANDROID_ID, so the raw id never leaves the tablet. */
    @SuppressLint("HardwareIds")
    private fun deviceId(context: Context): String {
        val raw = Settings.Secure.getString(context.contentResolver, Settings.Secure.ANDROID_ID) ?: "unknown"
        val digest = MessageDigest.getInstance("SHA-256").digest(("aside:" + raw).toByteArray())
        return digest.joinToString("") { "%02x".format(it) }
    }

    /** The name the user gave the tablet, else the model. */
    private fun deviceName(context: Context): String =
        Settings.Global.getString(context.contentResolver, Settings.Global.DEVICE_NAME)?.takeIf { it.isNotBlank() }
            ?: Build.MODEL

    private external fun init(dataDir: String, deviceId: String, deviceName: String, appVersion: String)

    /** Version of the Rust core. */
    external fun version(): String

    /** mDNS discovery of hosts; needs a MulticastLock held by the caller. */
    external fun discoveryStart()
    external fun discoveryStop()

    /** Pull-to-refresh: re-checks every host now. Blocking. */
    external fun refresh()

    /** Current hosts as a JSON array (aside-client hosts::HostView). */
    external fun hosts(): String

    /** Pair with a scanned `aside://pair?...` code. Blocking; returns pair::PairResult JSON. */
    external fun pairQr(uri: String): String

    /** Pair with a discovered host's 6-digit code. Blocking; returns pair::PairResult JSON. */
    external fun pairCode(hostId: String, code: String): String

    /** Forget a paired host on this tablet. */
    external fun forget(hostId: String)

    /**
     * Start streaming from a paired host into [surface]. Returns at once; poll [streamStats].
     * [codecs]: hardware decoders, preferred first, comma-separated ("hevc,h264").
     */
    external fun streamStart(hostId: String, surface: android.view.Surface, width: Int, height: Int, fps: Int, bitrateKbps: Int, codecs: String, viewOnly: Boolean, tenBit: Boolean, hdrMaxNits: Float, hdrMaxAvgNits: Float, hdrMinNits: Float): Boolean
    external fun streamStop()
    /**
     * Change stream parameters mid-session; 0 = unchanged. [tenBit]: -1 unchanged, 0 / 1.
     * [orientation]: -1 unchanged, else degrees to turn the PC's virtual display to.
     */
    external fun streamChange(width: Int, height: Int, fps: Int, bitrateKbps: Int, tenBit: Int = -1, orientation: Int = -1)
    external fun streamViewOnly(on: Boolean)
    /** Bitrate adaptation on / off (M4.3). */
    external fun streamAdaptive(on: Boolean)
    /** Design mode (M4.3): adaptation gives up frame rate first. */
    external fun streamDesign(on: Boolean)
    /** Trackpad / mouse modes: leave the PC's cursor out of the picture (the tablet draws its own). */
    external fun streamHideCursor(on: Boolean)
    /** Touch mode without virtual mouse: restore the PC's cursor on the next physical mouse move. */
    external fun streamDetachTouch(on: Boolean)
    /** Bumped whenever the PC's cursor changes. */
    external fun streamCursorSerial(): Int
    /** [visible u8][width, height, hotX, hotY as i32 LE][premultiplied RGBA]; empty if none yet. */
    external fun streamCursor(): ByteArray
    /** JSON stream::StreamStats ("{}" when not streaming). */
    external fun streamStats(): String

    // Input for the PC (StreamInput). x / y / sizes normalised to the video; -1 = unknown angle.
    external fun inputTouch(type: Int, pointerId: Int, x: Float, y: Float, pressure: Float, major: Float, minor: Float, rotationDeg: Int)
    external fun inputPen(type: Int, tool: Int, buttons: Int, x: Float, y: Float, pressure: Float, rotationDeg: Int, tiltDeg: Int)
    external fun inputKey(windowsVk: Int, down: Boolean, modifiers: Int)
    external fun inputMouseMove(x: Float, y: Float)
    /** Relative mouse movement in tablet pixels (captured touchpad / mouse). */
    external fun inputMouseRel(dx: Int, dy: Int)
    external fun inputMouseButton(button: Int, down: Boolean)
    external fun inputScroll(vertical: Int, horizontal: Int)
    /** Sends the input queued since the last flush as one datagram. */
    external fun inputFlush()

    /** Types Unicode text on the PC (KEYEVENTF_UNICODE) and sends it at once. */
    external fun inputText(text: String)

    /** The keyboard panel's input-method page is open: the PC reports focus and caret. */
    external fun streamImeActive(on: Boolean)

    /** [changes, resets, password 0/1, has caret 0/1, x, y, w, h] (caret normalised to the video). */
    external fun streamIme(): FloatArray?
}
