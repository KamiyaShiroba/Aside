package dev.aside.client

import android.content.Context
import android.text.Editable
import android.text.InputType
import android.text.TextWatcher
import android.view.KeyEvent
import android.view.inputmethod.BaseInputConnection
import android.view.inputmethod.EditorInfo
import android.view.inputmethod.InputConnection
import android.view.inputmethod.InputConnectionWrapper
import android.view.inputmethod.InputMethodManager
import android.widget.EditText

/**
 * The invisible text box the tablet's input method types into (design §9.10).
 *
 * Its content is the mirror buffer: what Aside typed on the PC since the last reset. After
 * every change the input method makes (commit, composition, deletion, whole-word correction)
 * the new content is compared with what the PC has, and only the difference is sent: some
 * Backspaces for what changed at the end, then the new text as Unicode. So the PC always
 * matches the buffer, and Backspace never deletes more than Aside typed.
 *
 * A placeholder character sits at the start: input methods that think the box is empty don't
 * send deletions, and deleting the placeholder is a real Backspace for the PC's own text.
 * Composition stays on the tablet until committed unless [liveComposition].
 */
class ImeSink(context: Context) : EditText(context) {
    /** Called with the text being composed (shown as a preview), "" when none. */
    var onComposing: (String) -> Unit = {}
    /** Send composition as it changes (English typing) instead of when committed. */
    var liveComposition = false
        set(v) { field = v; sync() }
    /** Input from the tablet is allowed (not view-only). */
    var allowed: () -> Boolean = { true }

    /** What the PC has from us since the last reset (without the placeholder). */
    private var mirror = ""
    private var busy = false
    private var batch = 0
    private var password = false
    /** False while EditText's constructor runs (it calls back before our fields exist). */
    private var ready = false

    init {
        background = null
        setTextColor(0)
        isCursorVisible = false
        isLongClickable = false
        setTextIsSelectable(false)
        imeOptions = EditorInfo.IME_FLAG_NO_EXTRACT_UI or EditorInfo.IME_FLAG_NO_FULLSCREEN or EditorInfo.IME_ACTION_NONE
        inputType = TEXT
        setText(PH.toString())
        setSelection(1)
        addTextChangedListener(object : TextWatcher {
            override fun beforeTextChanged(s: CharSequence?, start: Int, count: Int, after: Int) {}
            override fun onTextChanged(s: CharSequence?, start: Int, before: Int, count: Int) {}
            override fun afterTextChanged(s: Editable?) { if (batch == 0) sync() }
        })
        ready = true
    }

    override fun onCreateInputConnection(outAttrs: EditorInfo): InputConnection? {
        val ic = super.onCreateInputConnection(outAttrs) ?: return null
        outAttrs.imeOptions = outAttrs.imeOptions or EditorInfo.IME_FLAG_NO_EXTRACT_UI or EditorInfo.IME_FLAG_NO_FULLSCREEN
        // Re-check after every edit, including ones that only change the composing span.
        return object : InputConnectionWrapper(ic, true) {
            override fun beginBatchEdit(): Boolean { batch++; return super.beginBatchEdit() }
            override fun endBatchEdit(): Boolean {
                val r = super.endBatchEdit()
                batch = (batch - 1).coerceAtLeast(0)
                if (batch == 0) sync()
                return r
            }
            override fun finishComposingText(): Boolean = super.finishComposingText().also { if (batch == 0) sync() }
            override fun setComposingRegion(start: Int, end: Int): Boolean = super.setComposingRegion(start, end).also { if (batch == 0) sync() }
        }
    }

    /**
     * Keys the soft keyboard sends as key events (they reach the activity first). Delete is
     * applied to the buffer when it has something (the difference then goes to the PC), else
     * it is a real Backspace. Other keys go to the PC as keys; the buffer starts over.
     */
    fun softKey(e: KeyEvent): Boolean {
        if (e.keyCode == KeyEvent.KEYCODE_DEL) {
            if (e.action != KeyEvent.ACTION_DOWN) return true
            val t = text ?: return true
            val end = selectionEnd.coerceAtLeast(0)
            if (end > 1) {
                val start = Character.offsetByCodePoints(t, end, -1).coerceAtLeast(1)
                t.delete(start, end)
            } else if (allowed()) {
                Native.inputKey(VK_BACK, true, 0)
                Native.inputKey(VK_BACK, false, 0)
                Native.inputFlush()
            }
            return true
        }
        if (e.action == KeyEvent.ACTION_UP) post { reset() }
        return false
    }

    /** Forget the buffer (the PC's insertion point moved, or focus changed). */
    fun reset() {
        busy = true
        mirror = ""
        setText(PH.toString())
        setSelection(1)
        busy = false
        onComposing("")
        imm()?.restartInput(this)
    }

    /** The PC's focused control is a password box: keep the keyboard from learning it. */
    fun setPassword(on: Boolean) {
        if (on == password) return
        password = on
        inputType = if (on) InputType.TYPE_CLASS_TEXT or InputType.TYPE_TEXT_VARIATION_PASSWORD else TEXT
        reset()
    }

    fun showKeyboard() {
        requestFocus()
        post { imm()?.showSoftInput(this, 0) }
    }

    fun hideKeyboard() {
        imm()?.hideSoftInputFromWindow(windowToken, 0)
        clearFocus()
    }

    private fun imm() = context.getSystemService(Context.INPUT_METHOD_SERVICE) as? InputMethodManager

    override fun onSelectionChanged(selStart: Int, selEnd: Int) {
        super.onSelectionChanged(selStart, selEnd)
        // The input method moved the cursor (space-bar drag, arrow keys on the keyboard): move
        // the PC's caret as far, then start over from there.
        val t = text ?: return
        if (!ready || busy || batch > 0 || selStart != selEnd || selEnd >= t.length) return
        if (BaseInputConnection.getComposingSpanStart(t) >= 0) return
        val steps = if (selEnd == 0) 1 else Character.codePointCount(t, selEnd.coerceAtLeast(1), t.length)
        if (allowed()) {
            repeat(steps) {
                Native.inputKey(VK_LEFT, true, 0)
                Native.inputKey(VK_LEFT, false, 0)
            }
            Native.inputFlush()
        }
        post { reset() }
    }

    private fun sync() {
        if (!ready || busy) return
        val e = text ?: return
        busy = true
        try {
            // Placeholder deleted: the user deleted past our text - a real Backspace.
            if (e.isEmpty() || e[0] != PH) {
                if (allowed()) {
                    Native.inputKey(VK_BACK, true, 0)
                    Native.inputKey(VK_BACK, false, 0)
                    Native.inputFlush()
                }
                e.insert(0, PH.toString())
            }
            val cs = BaseInputConnection.getComposingSpanStart(e)
            val ce = BaseInputConnection.getComposingSpanEnd(e)
            val composing = cs in 1..ce && ce <= e.length && cs != ce
            val all = e.toString()
            val current = if (composing && !liveComposition) all.substring(1, cs) + all.substring(ce) else all.substring(1)
            onComposing(if (composing && !liveComposition) all.substring(cs, ce) else "")
            // Enter / Tab typed as text: the key itself on the PC, then start over.
            val brk = current.indexOfFirst { it == '\n' || it == '\t' }
            if (brk >= 0) {
                send(current.substring(0, brk))
                if (allowed()) {
                    val vk = if (current[brk] == '\n') VK_RETURN else VK_TAB
                    Native.inputKey(vk, true, 0)
                    Native.inputKey(vk, false, 0)
                    Native.inputFlush()
                }
                post { reset() }
                return
            }
            send(current)
        } finally {
            busy = false
        }
    }

    /** Brings the PC from [mirror] to [current]: Backspaces for what differs, then the rest. */
    private fun send(current: String) {
        if (current == mirror) return
        var p = 0
        val n = minOf(current.length, mirror.length)
        while (p < n && current[p] == mirror[p]) p++
        if (p > 0 && Character.isHighSurrogate(current[p - 1])) p-- // don't split a pair
        val back = mirror.codePointCount(p, mirror.length)
        val add = current.substring(p)
        if (allowed()) {
            if (back > 0) {
                repeat(back) {
                    Native.inputKey(VK_BACK, true, 0)
                    Native.inputKey(VK_BACK, false, 0)
                }
                Native.inputFlush()
            }
            if (add.isNotEmpty()) Native.inputText(add)
        }
        mirror = current
    }

    companion object {
        private const val PH = '​'
        private const val TEXT = InputType.TYPE_CLASS_TEXT or InputType.TYPE_TEXT_FLAG_MULTI_LINE or InputType.TYPE_TEXT_FLAG_AUTO_CORRECT
        const val VK_BACK = 0x08
        const val VK_TAB = 0x09
        const val VK_RETURN = 0x0D
        const val VK_LEFT = 0x25
    }
}
