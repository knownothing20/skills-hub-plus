import { renderToStaticMarkup } from 'react-dom/server'
import { createInstance } from 'i18next'
import { I18nextProvider } from 'react-i18next'
import { expect, it } from 'vitest'
import { UsagePage } from './UsagePage'
import { resources } from '../../i18n/resources'
import type { UsageSnapshot } from './types'

const now = new Date(2026, 10, 10, 14).getTime()
const sample: UsageSnapshot = {
  generatedAt: now,
  events: [
    { app: 'Orca', account: null, bot: 'desk', at: now, engine: 'test', name: 'draft',
      version: '1.0.0', kind: 'loaded', origin: 'native' },
    { app: 'Codex', account: null, bot: null, at: now, engine: null, name: 'read-only',
      version: null, kind: 'read', origin: 'unknown' },
  ],
  sources: [{ app: 'Orca', state: 'partial', oldestAt: now, hasMore: true }],
}

it.each(['zh', 'en'] as const)('renders the localized %s overview and states without native IPC', async lng => {
  const i18n = createInstance()
  await i18n.init({ lng, resources, interpolation: { escapeValue: false } })
  const t = resources[lng].translation.usage
  const render = (snapshot: UsageSnapshot | null, error = false, loading = false) =>
    renderToStaticMarkup(<I18nextProvider i18n={i18n}>
      <UsagePage snapshot={snapshot} loading={loading} error={error} skills={[]} onRefresh={() => {}} />
    </I18nextProvider>)
  const page = render(sample)
  expect(page).toContain(t.title)
  expect(page).toContain(t.coverage)
  expect(page).toContain(t.more)
  expect(page).toContain('draft')
  expect(page).not.toContain('read-only')
  expect(render(null, true)).toContain(t.error)
  expect(render(sample, true)).toContain(t.stale)
  expect(render(null, false, true)).toContain(t.loading)
  expect(render({ ...sample, events: [] })).toContain(t.noLoads)
})
