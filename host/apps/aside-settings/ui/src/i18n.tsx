// Same Fluent files as the daemon (host/locales/<lang>/main.ftl), bundled at build time.
// Lookup: chosen language -> zh-CN -> en -> the key.
import { FluentBundle, FluentResource, type FluentVariable } from '@fluent/bundle'
import { createContext, useContext, useMemo, type ReactNode } from 'react'

const sources = import.meta.glob('../../../../locales/*/main.ftl', { query: '?raw', import: 'default', eager: true }) as Record<string, string>

function bundleFor(tag: string): FluentBundle | null {
  const src = Object.entries(sources).find(([path]) => path.includes(`/${tag}/`))?.[1]
  if (src == null) return null
  const b = new FluentBundle(tag, { useIsolating: false })
  const errors = b.addResource(new FluentResource(src))
  if (errors.length) console.error(`${tag}: Fluent errors`, errors)
  return b
}

export type T = (key: string, args?: Record<string, FluentVariable>) => string

function makeT(tag: string): T {
  const chain = [...new Set([tag, 'zh-CN', 'en'])].map(bundleFor).filter((b): b is FluentBundle => b != null)
  return (key, args) => {
    const [id, attr] = key.split('.') as [string, string | undefined]
    for (const b of chain) {
      const msg = b.getMessage(id)
      const pattern = attr ? msg?.attributes[attr] : msg?.value
      if (pattern) return b.formatPattern(pattern, args)
    }
    console.warn(`i18n: missing ${key}`)
    return key
  }
}

const Ctx = createContext<T>(makeT('zh-CN'))

export function I18nProvider({ lang, children }: { lang: string; children: ReactNode }) {
  const t = useMemo(() => makeT(lang), [lang])
  return <Ctx.Provider value={t}>{children}</Ctx.Provider>
}

export const useT = () => useContext(Ctx)
