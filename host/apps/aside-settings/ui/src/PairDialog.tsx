import { useEffect, useRef, useState } from 'react'
import QRCode from 'qrcode'
import { CheckCircle2 } from 'lucide-react'
import type { Request, State } from './api'
import { useT } from './i18n'
import { Button } from '@/components/arc/button/button'
import { Dialog, DialogContent } from '@/components/arc/dialog/dialog'

/** "Add a tablet": QR code + 6-digit code while open (docs/protocol-v1.md §4). */
export function PairDialog({ open, onClose, state, send }: { open: boolean; onClose: () => void; state: State; send: (r: Request) => Promise<void> }) {
  const t = useT()
  const openedAt = useRef(0)
  const [qrImage, setQrImage] = useState<string | null>(null)
  const [now, setNow] = useState(() => Date.now() / 1000)
  const p = state.pairing
  const paired = state.lastPaired && state.lastPaired.at >= openedAt.current && openedAt.current > 0 ? state.lastPaired : null

  // Open the window on the PC when the dialog opens; close it when the dialog closes.
  useEffect(() => {
    if (!open) return
    openedAt.current = Math.floor(Date.now() / 1000)
    void send({ op: 'startPairing' })
    return () => void send({ op: 'stopPairing' })
  }, [open, send])

  useEffect(() => {
    if (!p) { setQrImage(null); return }
    void QRCode.toDataURL(p.qr, { margin: 1, width: 440, errorCorrectionLevel: 'M' }).then(setQrImage)
  }, [p?.qr])

  useEffect(() => {
    if (!open) return
    const timer = setInterval(() => setNow(Date.now() / 1000), 1000)
    return () => clearInterval(timer)
  }, [open])

  const left = p ? Math.max(0, p.expiresAt - now) : 0
  const mmss = `${Math.floor(left / 60)}:${String(Math.floor(left % 60)).padStart(2, '0')}`
  const renew = () => { openedAt.current = Math.floor(Date.now() / 1000); void send({ op: 'startPairing' }) }

  return (
    <Dialog open={open} onOpenChange={o => { if (!o) onClose() }}>
      {open && (
        <DialogContent title={paired ? t('settings-pair-done', { device: paired.name }) : t('settings-pair-title')}>
          {paired ? (
            <div className="pair-done">
              <CheckCircle2 size={48} className="pair-done-icon" />
              <p>{t('settings-pair-done-body')}</p>
              <div className="dialog-actions"><Button onClick={onClose}>{t('settings-pair-finish')}</Button></div>
            </div>
          ) : (
            <div className="pair">
              <p className="pair-step">{t('settings-pair-scan')}</p>
              <div className="pair-qr">{qrImage && left > 0 ? <img src={qrImage} alt="QR" /> : <span>{t('settings-pair-expired')}</span>}</div>
              <p className="pair-step">{t('settings-pair-or-code')}</p>
              {p && p.codeUsable && left > 0
                ? <div className="pair-code">{p.code.slice(0, 3)}<span /> {p.code.slice(3)}</div>
                : <p className="pair-warn">{left > 0 ? t('settings-pair-code-void') : t('settings-pair-expired')}</p>}
              <div className="pair-foot">
                <span>{left > 0 ? t('settings-pair-expires', { time: mmss }) : ''}</span>
                <Button variant="secondary" size="sm" onClick={renew}>{t('settings-pair-renew')}</Button>
              </div>
            </div>
          )}
        </DialogContent>
      )}
    </Dialog>
  )
}
