// Arc's ShortcutRecorder strings ("mod+alt+shift+a"; on Windows mod = Ctrl, meta = Win)
// <-> the daemon's Hotkey (modifier flags + KeyboardEvent.code).
import type { Hotkey } from './api'

const SYMBOLS: Record<string, string> = {
  ',': 'Comma', '.': 'Period', '/': 'Slash', ';': 'Semicolon', "'": 'Quote', '[': 'BracketLeft', ']': 'BracketRight',
  '\\': 'Backslash', '-': 'Minus', '=': 'Equal', '`': 'Backquote', space: 'Space', delete: 'Delete', home: 'Home', end: 'End',
  pageup: 'PageUp', pagedown: 'PageDown', up: 'ArrowUp', down: 'ArrowDown', left: 'ArrowLeft', right: 'ArrowRight',
}
const CODES = Object.fromEntries(Object.entries(SYMBOLS).map(([k, v]) => [v, k]))

function keyToCode(key: string): string | null {
  if (/^[a-z]$/.test(key)) return `Key${key.toUpperCase()}`
  if (/^\d$/.test(key)) return `Digit${key}`
  if (/^f([1-9]|1\d|2[0-4])$/.test(key)) return key.toUpperCase()
  return SYMBOLS[key] ?? null
}

function codeToKey(code: string): string | null {
  if (/^Key[A-Z]$/.test(code)) return code.slice(3).toLowerCase()
  if (/^Digit\d$/.test(code)) return code.slice(5)
  if (/^F\d{1,2}$/.test(code)) return code.toLowerCase()
  return CODES[code] ?? null
}

export function toShortcut(h: Hotkey | null): string | null {
  if (!h) return null
  const key = codeToKey(h.key)
  if (!key) return null
  return [h.ctrl && 'mod', h.alt && 'alt', h.shift && 'shift', h.win && 'meta', key].filter(Boolean).join('+')
}

/** null when the combination can't be a global shortcut (needs Ctrl, Alt or Win). */
export function fromShortcut(s: string | null): Hotkey | null {
  if (!s) return null
  const parts = s.split('+')
  const key = keyToCode(parts[parts.length - 1] ?? '')
  const h: Hotkey = { ctrl: parts.includes('mod') || parts.includes('ctrl'), alt: parts.includes('alt'), shift: parts.includes('shift'), win: parts.includes('meta'), key: key ?? '' }
  return key && (h.ctrl || h.alt || h.win) ? h : null
}
