import { useCallback, useEffect, useState, type ReactNode } from 'react'
import { getCurrentWindow } from '@tauri-apps/api/window'
import { ChevronDown, ChevronLeft, ChevronRight, Copy, Info, Plus, Keyboard, Minus, Monitor, MousePointer2, Settings as Gear, SlidersHorizontal, Square, TabletSmartphone, X } from 'lucide-react'
import { call, type Device, type Request, type Settings, type State } from './api'
import { I18nProvider, useT } from './i18n'
import { fromShortcut, toShortcut } from './hotkey'
import { PairDialog } from './PairDialog'
import { invoke } from '@tauri-apps/api/core'
import { listen } from '@tauri-apps/api/event'
import { Alert } from '@/components/arc/alert/alert'
import { Badge } from '@/components/arc/badge/badge'
import { Button } from '@/components/arc/button/button'
import { Dialog, DialogContent } from '@/components/arc/dialog/dialog'
import SegmentedControl from '@/components/arc/segmented-control/segmented-control'
import { Select } from '@/components/arc/select/select'
import { ShortcutRecorder } from '@/components/arc/shortcut-recorder/shortcut-recorder'
import { Slider } from '@/components/arc/slider/slider'
import { Switch } from '@/components/arc/switch/switch'

type Page = 'devices' | 'display' | 'input' | 'shortcuts' | 'general'

/** Sidebar: collapsible groups; "general" sits at the bottom. */
const GROUPS: { id: string; icon: ReactNode; pages: { id: Page; icon: ReactNode; label?: string }[] }[] = [
  { id: 'settings-group-devices', icon: <TabletSmartphone size={16} />, pages: [{ id: 'devices', icon: <TabletSmartphone size={16} />, label: 'settings-nav-paired' }] },
  {
    id: 'settings-group-preferences',
    icon: <SlidersHorizontal size={16} />,
    pages: [
      { id: 'display', icon: <Monitor size={16} /> },
      { id: 'input', icon: <MousePointer2 size={16} /> },
      { id: 'shortcuts', icon: <Keyboard size={16} /> },
    ],
  },
]

const pageTitle = (p: Page) => (p === 'devices' ? 'settings-nav-paired' : `settings-nav-${p}`)

const appWindow = getCurrentWindow()

/** Remembered per viewer (layout conveniences only). */
function useStored<T>(key: string, initial: T): [T, (v: T) => void] {
  const [v, setV] = useState<T>(() => {
    try {
      const s = localStorage.getItem(key)
      return s == null ? initial : (JSON.parse(s) as T)
    } catch {
      return initial
    }
  })
  const set = (next: T) => {
    setV(next)
    try { localStorage.setItem(key, JSON.stringify(next)) } catch { /* ignore */ }
  }
  return [v, set]
}

export default function App() {
  const [state, setState] = useState<State | null>(null)
  const [offline, setOffline] = useState(false)
  const [error, setError] = useState<string | null>(null)

  const send = useCallback(async (req: Request) => {
    try {
      setState(await call(req))
      setOffline(false)
      setError(null)
    } catch (e) {
      if (req.op === 'quit') return
      const msg = String(e)
      if (req.op === 'getState' || msg.includes('not reachable')) setOffline(true)
      else setError(msg)
    }
  }, [])

  useEffect(() => {
    void send({ op: 'getState' })
    // Connection status and devices change on their own; keep them fresh while open.
    const timer = setInterval(() => void send({ op: 'getState' }), 2000)
    return () => clearInterval(timer)
  }, [send])

  return (
    <I18nProvider lang={state?.language ?? navigator.language}>
      <div className="window">
        <TitleBar />
        {offline ? <Offline onRetry={() => void send({ op: 'getState' })} /> : state && <Shell state={state} send={send} error={error} />}
      </div>
    </I18nProvider>
  )
}

function TitleBar() {
  const t = useT()
  const [maximized, setMaximized] = useState(false)
  useEffect(() => {
    const sync = () => void appWindow.isMaximized().then(setMaximized)
    sync()
    const off = appWindow.onResized(sync)
    return () => void off.then(f => f())
  }, [])
  const maxKey = maximized ? 'settings-window-restore' : 'settings-window-maximize'
  useEffect(() => {
    document.title = t('settings-title')
    void appWindow.setTitle(t('settings-title'))
  }, [t])
  return (
    <header className="titlebar" data-tauri-drag-region>
      <span className="app-mark" aria-hidden="true">
        <svg viewBox="0 0 128 128" width="18" height="18" fill="none">
          <defs>
            <linearGradient id="tb-main" x1="8" y1="22" x2="36.8" y2="106" gradientUnits="userSpaceOnUse">
              <stop offset="0%" stopColor="#3BC177" />
              <stop offset="100%" stopColor="#228751" />
            </linearGradient>
            <linearGradient id="tb-sub" x1="86" y1="42" x2="103" y2="106" gradientUnits="userSpaceOnUse">
              <stop offset="0%" stopColor="#FFFFFF" />
              <stop offset="100%" stopColor="#D8F3E4" />
            </linearGradient>
          </defs>
          <rect x="8" y="22" width="72" height="84" rx="14" fill="url(#tb-main)" />
          <rect x="86" y="42" width="34" height="64" rx="10" fill="url(#tb-sub)" stroke="#228751" strokeOpacity="0.28" strokeWidth="3" />
        </svg>
      </span>
      <span className="titlebar-text" data-tauri-drag-region>{t('settings-title')}</span>
      <div className="window-buttons">
        <button aria-label={t('settings-window-minimize')} title={t('settings-window-minimize')} onClick={() => void appWindow.minimize()}><Minus size={16} strokeWidth={1.5} /></button>
        <button aria-label={t(maxKey)} title={t(maxKey)} onClick={() => void appWindow.toggleMaximize()}>
          {maximized ? <Copy size={12} strokeWidth={1.5} style={{ transform: 'scaleX(-1)' }} /> : <Square size={12} strokeWidth={1.5} />}
        </button>
        <button className="close" aria-label={t('settings-window-close')} title={t('settings-window-close')} onClick={() => void appWindow.close()}><X size={17} strokeWidth={1.5} /></button>
      </div>
    </header>
  )
}

function Offline({ onRetry }: { onRetry: () => void }) {
  const t = useT()
  return (
    <div className="offline">
      <p>{t('settings-daemon-offline')}</p>
      <Button onClick={onRetry}>{t('settings-retry')}</Button>
    </div>
  )
}

function Shell({ state, send, error }: { state: State; send: (r: Request) => Promise<void>; error: string | null }) {
  const t = useT()
  const [page, setPage] = useStored<Page>('page', 'devices')
  const [collapsed, setCollapsed] = useStored<string[]>('collapsed', [])
  const [deviceId, setDeviceId] = useState<string | null>(null)
  const [pairing, setPairing] = useState(false)
  const openPairing = () => { go('devices'); setPairing(true) }
  // Tray "Add a device…": launched with --pair, or asked again while already open.
  useEffect(() => {
    void invoke<boolean>('started_for_pairing').then(yes => { if (yes) openPairing() })
    const off = listen('open-pairing', () => openPairing())
    return () => void off.then(f => f())
  }, [])
  const set = (patch: Partial<Settings>) => void send({ op: 'setSettings', settings: { ...state.settings, ...patch } })
  const go = (p: Page) => { setPage(p); setDeviceId(null) }
  const device = state.devices.find(d => d.id === deviceId) ?? null

  return (
    <div className="body">
      <nav className="sidebar">
        {GROUPS.map(g => {
          const open = !collapsed.includes(g.id)
          return (
            <div key={g.id} className="nav-group">
              <button className="nav-group-head" aria-expanded={open} onClick={() => setCollapsed(open ? [...collapsed, g.id] : collapsed.filter(c => c !== g.id))}>
                {g.icon}
                <span>{t(g.id)}</span>
                <ChevronDown size={14} className="chev" />
              </button>
              {open && g.pages.map(p => (
                <button key={p.id} className="nav-item" aria-current={page === p.id ? 'page' : undefined} onClick={() => go(p.id)}>
                  {p.icon}
                  <span>{t(p.label ?? `settings-nav-${p.id}`)}</span>
                </button>
              ))}
            </div>
          )
        })}
        <div className="spacer" />
        <button className="nav-item bottom" aria-current={page === 'general' ? 'page' : undefined} onClick={() => go('general')}>
          <Gear size={16} />
          <span>{t('settings-nav-general')}</span>
          {state.update?.available && <span className="nav-dot" aria-hidden="true" />}
        </button>
      </nav>
      <main className="content">
        <div className="content-inner">
          {device ? (
            <button className="back" onClick={() => setDeviceId(null)}><ChevronLeft size={16} />{t('settings-device-back')}</button>
          ) : null}
          <div className="page-head">
            <h1>{device ? device.name : t(pageTitle(page))}</h1>
            {page === 'devices' && !device && <Button variant="secondary" size="sm" onClick={() => setPairing(true)}><Plus size={15} />{t('settings-add-device')}</Button>}
          </div>
          {error && <Alert className="error-banner" tone="danger" title={error} />}
          {page === 'devices' && (device ? <DeviceDetail d={device} lang={state.language} send={send} onGone={() => setDeviceId(null)} /> : <Devices devices={state.devices} onOpen={setDeviceId} onAdd={() => setPairing(true)} />)}
          <PairDialog open={pairing} onClose={() => setPairing(false)} state={state} send={send} />
          {page === 'display' && (
            <List>
              {state.hdr && (
                <Row title={t('settings-hdr')} hint={t('settings-hdr.hint')}>
                  <Switch aria-label={t('settings-hdr')} checked={state.hdr.on} onCheckedChange={v => void send({ op: 'setHdr', on: v })} />
                </Row>
              )}
              <Row title={t('settings-mouse-guard')} hint={t('settings-mouse-guard.hint')}>
                <Switch aria-label={t('settings-mouse-guard')} checked={state.settings.mouseGuard} onCheckedChange={v => set({ mouseGuard: v })} />
              </Row>
            </List>
          )}
          {page === 'input' && (
            <List>
              <div className="row stack">
                <SpeedSlider value={state.settings.trackpadSpeed} onCommit={v => set({ trackpadSpeed: v })} />
                <div className="row-hint">{t('settings-trackpad-speed.hint')}</div>
              </div>
              <div className="row stack">
                <RowText title={t('settings-pen-cursor')} hint={t('settings-pen-cursor.hint')} />
                <SegmentedControl
                  label={t('settings-pen-cursor')}
                  fullWidth
                  value={state.settings.penCursor}
                  onValueChange={v => set({ penCursor: v as Settings['penCursor'] })}
                  options={[
                    { value: 'system', label: t('settings-pen-cursor.system') },
                    { value: 'windowsPen', label: t('settings-pen-cursor.windows-pen') },
                    { value: 'hidden', label: t('settings-pen-cursor.hidden') },
                  ]}
                />
              </div>
              <PenInputRow state={state} set={set} send={send} />
            </List>
          )}
          {page === 'shortcuts' && <Shortcuts state={state} set={set} />}
          {page === 'general' && (
            <List>
              <Row title={t('settings-auto-start')} hint={t('settings-auto-start.hint')}>
                <Switch aria-label={t('settings-auto-start')} checked={state.settings.autoStart} onCheckedChange={v => set({ autoStart: v })} />
              </Row>
              <Row title={t('settings-silent-start')} hint={t('settings-silent-start.hint')}>
                <Switch aria-label={t('settings-silent-start')} checked={state.settings.silentStart} onCheckedChange={v => set({ silentStart: v })} />
              </Row>
              <div className="row stack">
                <Select
                  label={t('settings-language')}
                  value={state.settings.language ?? 'auto'}
                  onValueChange={v => set({ language: v === 'auto' ? null : v })}
                  options={[{ value: 'auto', label: t('settings-language-auto') }, ...state.languages.map(l => ({ value: l.tag, label: l.name }))]}
                />
              </div>
              <UpdateRow state={state} send={send} />
              <Row title={t('settings-quit')} hint={t('settings-quit.hint')}>
                <Button variant="danger" size="sm" onClick={() => void send({ op: 'quit' })}>{t('settings-quit')}</Button>
              </Row>
            </List>
          )}
        </div>
      </main>
    </div>
  )
}

/** Follows the thumb while dragging (the readout updates live); saves on release. */
function SpeedSlider({ value, onCommit }: { value: number; onCommit: (v: number) => void }) {
  const t = useT()
  const [live, setLive] = useState<number | null>(null)
  // Drop the local value once the daemon has stored it (no snap back while the save is in flight).
  useEffect(() => setLive(null), [value])
  return (
    <Slider
      label={t('settings-trackpad-speed')}
      min={0.25}
      max={4}
      step={0.05}
      marks={[1]}
      value={live ?? value}
      format={v => `${v.toFixed(2)}×`}
      onValueChange={setLive}
      onValueCommit={onCommit}
    />
  )
}

/** Pen input backend (Windows Ink / Wintab) + system wintab32.dll status. */
function PenInputRow({ state, set, send }: { state: State; set: (p: Partial<Settings>) => void; send: (r: Request) => Promise<void> }) {
  const t = useT()
  const [busy, setBusy] = useState(false)
  const w = state.wintab
  const thirdParty = w.kind === 'thirdParty'
  const installed = w.kind === 'installed'
  const value = installed ? state.settings.penInput : 'windowsInk'

  const run = async (req: Request) => {
    setBusy(true)
    try { await send(req) } finally { setBusy(false) }
  }

  return (
    <div className="row stack">
      <RowText title={t('settings-pen-input')} hint={t('settings-pen-input.hint')} />
      <SegmentedControl
        label={t('settings-pen-input')}
        fullWidth
        value={value}
        onValueChange={v => {
          if (v === 'windowsInk') set({ penInput: 'windowsInk' })
          else if (installed) set({ penInput: 'wintab' })
          else if (!thirdParty && !busy) void run({ op: 'installWintab' })
        }}
        options={[
          { value: 'windowsInk', label: t('settings-pen-input.windows-ink') },
          { value: 'wintab', label: t('settings-pen-input.wintab'), disabled: thirdParty },
        ]}
      />
      {thirdParty && (
        <Alert
          tone="info"
          title={w.provider ? t('settings-wintab-conflict', { provider: w.provider }) : t('settings-wintab-conflict-unknown')}
        />
      )}
      {w.kind === 'notInstalled' && (
        <div className="wintab-status">
          <div className="row-hint">{t('settings-wintab-not-installed')}</div>
          <Button variant="secondary" size="sm" disabled={busy} onClick={() => void run({ op: 'installWintab' })}>
            {t('settings-wintab-install')}
          </Button>
        </div>
      )}
      {installed && (
        <div className="wintab-status">
          <div className="row-hint">{t('settings-wintab-installed')}</div>
          <Button variant="secondary" size="sm" disabled={busy} onClick={() => void run({ op: 'uninstallWintab' })}>
            {t('settings-wintab-uninstall')}
          </Button>
        </div>
      )}
    </div>
  )
}

/** Version row + manual GitHub Releases check + release notes when an update exists. */
function UpdateRow({ state, send }: { state: State; send: (r: Request) => Promise<void> }) {
  const t = useT()
  const [busy, setBusy] = useState(false)
  const u = state.update
  const checking = busy || Boolean(u?.checking)
  const available = u?.available ?? null

  const hint = checking
    ? t('settings-update-checking')
    : available
      ? t('settings-update-available', { version: available.version })
      : u?.error
        ? u.error
        : u?.checkedAt != null
          ? t('settings-update-latest')
          : undefined

  const check = async () => {
    setBusy(true)
    try { await send({ op: 'checkUpdate' }) } finally { setBusy(false) }
  }

  return (
    <>
      <Row title={t('settings-version', { version: state.version })} hint={hint}>
        <Button variant="secondary" size="sm" disabled={checking} onClick={() => void check()}>
          {checking ? t('settings-update-checking') : t('settings-update-check')}
        </Button>
      </Row>
      {available && (
        <div className="row stack">
          <div className="wintab-status">
            <RowText title={t('settings-update-available', { version: available.version })} />
            <Button size="sm" onClick={() => void send({ op: 'openUpdate' })}>
              {t('settings-update-download')}
            </Button>
          </div>
          {available.notes && <div className="update-notes">{available.notes}</div>}
        </div>
      )}
    </>
  )
}

/** A card of rows separated by hairlines (Windows 11 settings style). */
function List({ children }: { children: ReactNode }) {
  return <div className="list">{children}</div>
}

function RowText({ title, hint }: { title: string; hint?: string }) {
  return (
    <div className="row-text">
      <div className="row-title">{title}</div>
      {hint && <div className="row-hint">{hint}</div>}
    </div>
  )
}

function Row({ title, hint, children }: { title: string; hint?: string; children: ReactNode }) {
  return (
    <div className="row">
      <RowText title={title} hint={hint} />
      {children}
    </div>
  )
}

function Shortcuts({ state, set }: { state: State; set: (p: Partial<Settings>) => void }) {
  const t = useT()
  const [invalid, setInvalid] = useState(false)
  return (
    <>
      {!state.recallHotkeyOk && state.settings.recallHotkey && <Alert className="error-banner" tone="warning" title={t('settings-shortcut-failed')} />}
      <List>
        <div className="row stack">
          <RowText title={t('settings-shortcut-recall')} hint={t('settings-shortcut-recall.hint')} />
          <ShortcutRecorder
            label={t('settings-shortcut-recall')}
            hideLabel
            platform="other"
            requireModifier
            placeholder={t('settings-shortcut-disabled')}
            value={toShortcut(state.settings.recallHotkey)}
            onValueChange={v => {
              const h = fromShortcut(v)
              setInvalid(v != null && h == null)
              if (v == null || h != null) set({ recallHotkey: h })
            }}
          />
          {invalid && <div className="row-hint">{t('settings-shortcut-failed')}</div>}
        </div>
      </List>
    </>
  )
}

function Devices({ devices, onOpen, onAdd }: { devices: Device[]; onOpen: (id: string) => void; onAdd: () => void }) {
  const t = useT()
  const [bannerClosed, setBannerClosed] = useStored('pairBannerClosed', false)
  const [open, setOpen] = useState(true)
  return (
    <>
      {(!bannerClosed || devices.length === 0) && (
        <div className="banner">
          <Info size={18} className="banner-icon" />
          <div className="banner-text">
            <div className="banner-title">{t('settings-pair-banner-title')}</div>
            <div className="banner-body">{t('settings-pair-banner-body')}</div>
            <Button size="sm" className="banner-action" onClick={onAdd}><Plus size={15} />{t('settings-add-device')}</Button>
          </div>
          {devices.length > 0 && (
            <button className="icon-button" aria-label={t('settings-window-close')} onClick={() => setBannerClosed(true)}><X size={16} /></button>
          )}
        </div>
      )}
      {devices.length > 0 && (
        <>
          <button className="group-head" aria-expanded={open} onClick={() => setOpen(!open)}>
            <ChevronDown size={15} className="chev" />
            {t('settings-device-group-tablets', { count: devices.length })}
          </button>
          {open && (
            <div className="device-list">
              {devices.map(d => (
                <button key={d.id} className="device-row" onClick={() => onOpen(d.id)}>
                  <span className="tile"><TabletSmartphone size={18} /></span>
                  <span className="device-name">{d.name}</span>
                  {d.connected && <Badge tone="success" size="sm" dot>{t('settings-device-connected')}</Badge>}
                  {!d.trusted && <Badge tone="warning" size="sm">{t('settings-device-untrusted')}</Badge>}
                  {d.blockInput && <Badge tone="info" size="sm">{t('settings-device-block-input')}</Badge>}
                  <ChevronRight size={16} className="row-chevron" />
                </button>
              ))}
            </div>
          )}
        </>
      )}
    </>
  )
}

function DeviceDetail({ d, lang, send, onGone }: { d: Device; lang: string; send: (r: Request) => Promise<void>; onGone: () => void }) {
  const t = useT()
  const [confirm, setConfirm] = useState(false)
  const date = new Intl.DateTimeFormat(lang, { dateStyle: 'medium' })
  return (
    <>
      <div className="detail-meta">
        {d.connected && <Badge tone="success" size="sm" dot>{t('settings-device-connected')}</Badge>}
        {d.pairedAt != null && <span>{t('settings-device-paired-at', { date: date.format(new Date(d.pairedAt * 1000)) })}</span>}
      </div>
      <List>
        <Row title={t('settings-device-trusted')} hint={t('settings-device-trusted.hint')}>
          <Switch aria-label={t('settings-device-trusted')} checked={d.trusted} onCheckedChange={v => void send({ op: 'setTrusted', id: d.id, trusted: v })} />
        </Row>
        <Row title={t('settings-device-block-input')} hint={t('settings-device-block-input.hint')}>
          <Switch aria-label={t('settings-device-block-input')} checked={d.blockInput} onCheckedChange={v => void send({ op: 'setBlockInput', id: d.id, blockInput: v })} />
        </Row>
        <Row title={t('settings-device-unpair')}>
          <Button variant="danger" size="sm" onClick={() => setConfirm(true)}>{t('settings-device-unpair')}</Button>
        </Row>
      </List>
      <Dialog open={confirm} onOpenChange={setConfirm}>
        <DialogContent title={t('settings-device-unpair')} description={t('settings-device-unpair-confirm', { device: d.name })}>
          <div className="dialog-actions">
            <Button variant="secondary" onClick={() => setConfirm(false)}>{t('dialog-cancel')}</Button>
            <Button variant="danger" onClick={() => { setConfirm(false); onGone(); void send({ op: 'unpair', id: d.id }) }}>{t('settings-device-unpair')}</Button>
          </div>
        </DialogContent>
      </Dialog>
    </>
  )
}
