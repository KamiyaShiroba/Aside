import { StrictMode } from 'react'
import { createRoot } from 'react-dom/client'
import { invoke } from '@tauri-apps/api/core'
import '@/components/arc/foundation.css'
import './app.css'
import App from './App'

// Follow the Windows light/dark setting. The sidebar and title bar show a system-drawn frosted
// glass (see backdrop.rs) tinted to match; without it the page paints a solid background.
const GLASS_TINT: Record<string, [number, number, number, number]> = { light: [243, 243, 243, 165], dark: [32, 32, 32, 185] }
const dark = window.matchMedia('(prefers-color-scheme: dark)')
const applyTheme = () => {
  const theme = dark.matches ? 'dark' : 'light'
  document.documentElement.dataset.theme = theme
  void invoke<boolean>('glass', { rgba: GLASS_TINT[theme] })
    .then(ok => document.documentElement.classList.toggle('no-glass', !ok))
    .catch(() => document.documentElement.classList.add('no-glass'))
}
applyTheme()
dark.addEventListener('change', applyTheme)
document.documentElement.dataset.accent = 'green'

createRoot(document.getElementById('root')!).render(
  <StrictMode>
    <App />
  </StrictMode>,
)
