// Mirrors aside_proto::daemon_api / settings (camelCase JSON).
import { invoke } from '@tauri-apps/api/core'

export interface Hotkey { ctrl: boolean; alt: boolean; shift: boolean; win: boolean; key: string }
export type PenCursor = 'system' | 'windowsPen' | 'hidden'
export type PenInput = 'windowsInk' | 'wintab'

export type WintabStatus =
  | { kind: 'notInstalled' }
  | { kind: 'installed' }
  | { kind: 'thirdParty'; provider: string }

export interface Settings {
  language: string | null
  mouseGuard: boolean
  recallHotkey: Hotkey | null
  trackpadSpeed: number
  penCursor: PenCursor
  penInput: PenInput
  autoStart: boolean
  silentStart: boolean
}

export interface Device {
  id: string
  name: string
  trusted: boolean
  blockInput: boolean
  pairedAt: number | null
  connected: boolean
}

export interface UpdateInfo {
  version: string
  pageUrl: string
  downloadUrl?: string
  notes: string
}

export interface UpdateState {
  available: UpdateInfo | null
  checkedAt: number | null
  checking: boolean
  error: string | null
}

export interface State {
  settings: Settings
  devices: Device[]
  language: string
  languages: { tag: string; name: string }[]
  recallHotkeyOk: boolean
  version: string
  pairing: { qr: string; code: string; expiresAt: number; codeUsable: boolean } | null
  lastPaired: { name: string; at: number } | null
  /** Windows HDR on the virtual display; null when no paired tablet shows HDR. */
  hdr: { on: boolean } | null
  /** System Wintab provider state (C:\Windows\System32\wintab32.dll). */
  wintab: WintabStatus
  /** Latest GitHub Releases check state. */
  update: UpdateState
}

export type Request =
  | { op: 'getState' }
  | { op: 'setSettings'; settings: Settings }
  | { op: 'setTrusted'; id: string; trusted: boolean }
  | { op: 'setBlockInput'; id: string; blockInput: boolean }
  | { op: 'unpair'; id: string }
  | { op: 'startPairing' }
  | { op: 'stopPairing' }
  | { op: 'setHdr'; on: boolean }
  | { op: 'installWintab' }
  | { op: 'uninstallWintab' }
  | { op: 'quit' }
  | { op: 'checkUpdate' }
  | { op: 'openUpdate' }

interface Response { ok: boolean; error?: string; state?: State }

/** Throws when the daemon is unreachable or rejects the request. */
export async function call(request: Request): Promise<State> {
  const r = await invoke<Response>('daemon', { request })
  if (!r.ok || !r.state) throw new Error(r.error ?? 'request failed')
  return r.state
}
