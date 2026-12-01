import { renderToStaticMarkup } from 'react-dom/server'
import type { TFunction } from 'i18next'
import { describe, expect, it } from 'vitest'
import FilterBar from './FilterBar'

const t = ((key: string) => key) as TFunction

const baseProps = {
  sortBy: 'updated' as const,
  searchQuery: '',
  scopeFilter: 'all' as const,
  toolFilter: 'all',
  toolOptions: [],
  tags: [],
  selectedTagIds: [],
  includeUntagged: true,
  untaggedCount: 0,
  totalCount: 50,
  bulkMode: false,
  bulkSelectedCount: 0,
  viewMode: 'list' as const,
  onSortChange: () => {},
  onSearchChange: () => {},
  onScopeFilterChange: () => {},
  onToolFilterChange: () => {},
  onToggleTag: () => {},
  onToggleUntagged: () => {},
  onClearTags: () => {},
  onManageTags: () => {},
  onToggleBulkMode: () => {},
  onViewModeChange: () => {},
  t,
}

describe('FilterBar — 同步全部按钮', () => {
  it('给了 onSyncAll 才渲染，且用 Merge 图标与刷新按钮区分', () => {
    const html = renderToStaticMarkup(
      <FilterBar {...baseProps} onRefresh={() => {}} onSyncAll={() => {}} />,
    )

    expect(html).toContain('filter-sync-all-btn')
    // 刷新按钮仍在，两个按钮并存不互相顶替
    expect(html).toContain('filter-refresh-btn')
    // 同步全部用自己的图标类，不复制刷新的 lucide-refresh-cw
    expect(html).toContain('lucide-merge')
    expect(html).toContain('lucide-refresh-cw')
  })

  it('没给 onSyncAll 就不渲染，避免在没有该能力的环境里出现死按钮', () => {
    const html = renderToStaticMarkup(<FilterBar {...baseProps} onRefresh={() => {}} />)

    expect(html).not.toContain('filter-sync-all-btn')
    expect(html).toContain('filter-refresh-btn')
  })

  it('忙碌时禁用并带 is-busy，防止重复触发', () => {
    const html = renderToStaticMarkup(
      <FilterBar {...baseProps} onSyncAll={() => {}} syncAllBusy />,
    )

    expect(html).toContain('filter-sync-all-btn')
    expect(html).toContain('is-busy')
    expect(html).toMatch(/filter-sync-all-btn[^>]*disabled/)
  })

  it('工具栏文案走 i18n 键，不再硬编码中文', () => {
    const html = renderToStaticMarkup(
      <FilterBar {...baseProps} onSyncAll={() => {}} />,
    )

    // 文案落在 filter.syncAllTitle / filter.syncAll 两个键上：
    // 中文与英文都在 locale 里，组件里不该再出现裸中文。
    expect(html).toContain('title="filter.syncAllTitle"')
    expect(html).toContain('aria-label="filter.syncAll"')
    expect(html).not.toMatch(/母库也参与比较/)
  })
})

describe('FilterBar — 扫描本机技能按钮', () => {
  it('给了 onScanLocal 才渲染，用 Radar 图标与刷新/同步区分', () => {
    const html = renderToStaticMarkup(
      <FilterBar {...baseProps} onRefresh={() => {}} onScanLocal={() => {}} />,
    )

    expect(html).toContain('filter-scan-local-btn')
    expect(html).toContain('lucide-radar')
    // 三个按钮并存，谁也没顶掉谁
    expect(html).toContain('lucide-refresh-cw')
  })

  it('没给 onScanLocal 就不渲染', () => {
    const html = renderToStaticMarkup(<FilterBar {...baseProps} onRefresh={() => {}} />)

    expect(html).not.toContain('filter-scan-local-btn')
  })

  it('文案走 filter.scanLocalTitle / filter.scanLocal 键', () => {
    const html = renderToStaticMarkup(<FilterBar {...baseProps} onScanLocal={() => {}} />)

    expect(html).toContain('title="filter.scanLocalTitle"')
    expect(html).toContain('aria-label="filter.scanLocal"')
  })

  it('扫描中禁用并带 is-busy，防止重复触发', () => {
    const html = renderToStaticMarkup(
      <FilterBar {...baseProps} onScanLocal={() => {}} scanLocalBusy />,
    )

    expect(html).toContain('filter-scan-local-btn')
    expect(html).toContain('is-busy')
    expect(html).toMatch(/filter-scan-local-btn[^>]*disabled/)
  })

  it('扫描中把悬浮提示换成「正在扫描」，让转圈图标有文字说明', () => {
    const html = renderToStaticMarkup(
      <FilterBar {...baseProps} onScanLocal={() => {}} scanLocalBusy />,
    )

    expect(html).toContain('title="filter.scanLocalBusy"')
    expect(html).not.toContain('title="filter.scanLocalTitle"')
  })

  it('有进度时把提示细化成带数字的文案', () => {
    const scanning = renderToStaticMarkup(
      <FilterBar
        {...baseProps}
        onScanLocal={() => {}}
        scanLocalBusy
        scanProgress={{ stage: 'scanning', done: 12, total: 55 }}
      />,
    )
    expect(scanning).toContain('title="filter.scanLocalProgress"')

    const hashing = renderToStaticMarkup(
      <FilterBar
        {...baseProps}
        onScanLocal={() => {}}
        scanLocalBusy
        scanProgress={{ stage: 'hashing', done: 3, total: 40 }}
      />,
    )
    expect(hashing).toContain('title="filter.scanLocalHashing"')
  })
})