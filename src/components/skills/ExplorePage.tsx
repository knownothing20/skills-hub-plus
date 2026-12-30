import { memo, useMemo, useState } from 'react'
import { MessageCircle, Plus, RefreshCw, Search, SlidersHorizontal, Star } from 'lucide-react'
import type { TFunction } from 'i18next'
import { InventoryStatus, LocalSkillRow } from './QuickAssignments'
import { matchesLocal } from './localRules'
import type { LocalInventory } from '../../hooks/useLocalInventory'
import type { OnboardingPlan, FeaturedSkillDto, ManagedSkill, OnlineSkillDto } from './types'

type DiscoveryProps = {
  inventory: LocalInventory
  plan: OnboardingPlan | null
  onReviewImport: () => void
  onOpenScanSettings: () => void
  loading: boolean
  t: TFunction
}

export function LocalDiscovery({ inventory, plan, onReviewImport, onOpenScanSettings, loading, t }: DiscoveryProps) {
  const [query, setQuery] = useState('')
  const items = inventory.items.filter(item => matchesLocal(item, query))
  return <>
    <div className="explore-hero">
      <div className="explore-search-row">
        <div className="explore-search-wrap">
          <Search size={16} className="explore-search-icon" />
          <input type="search" className="explore-search-input" aria-label={t('inventory.search')}
            placeholder={t('inventory.search')} value={query} onChange={e => setQuery(e.target.value)}/>
        </div>
        <button type="button" className="btn btn-secondary" onClick={inventory.refresh}
          disabled={loading || inventory.reading || inventory.writing}><RefreshCw size={15}/>{t('bots.refresh')}</button>
      </div>
      <div className="explore-source-label">{t('inventory.hint')}</div>
    </div>
    <div className="explore-scroll local-discovery">
      {!query.trim() && plan && plan.groups && plan.groups.length > 0 ? (
        <div className="discovered-banner">
          <div className="banner-left">
            <div className="banner-icon">
              <MessageCircle size={18} />
            </div>
            <div className="banner-content">
              <div className="banner-title">{t('discoveredTitle')}</div>
              <div className="banner-subtitle">
                {t('discoveredCount', { count: plan.groups.length })}{' '}
                {plan.groups.slice(0, 5).map((g) => g.name).join(' · ')}
                {plan.groups.length > 5 ? ' …' : ''}
              </div>
            </div>
          </div>
          <div className="discovered-banner-actions">
            <button
              className="btn btn-secondary"
              type="button"
              onClick={onOpenScanSettings}
              disabled={loading}
            >
              <SlidersHorizontal size={15} />
              {t('discoveryScan.action')}
            </button>
            <button
              className="btn btn-warning"
              type="button"
              onClick={onReviewImport}
              disabled={loading}
            >
              {t('reviewImport')}
            </button>
          </div>
        </div>
      ) : null}
      <InventoryStatus inventory={inventory}/>
      {!items.length && (query.trim() || !plan?.groups?.length) && !inventory.reading && !inventory.error &&
        <div className="explore-empty">{t(query.trim() ? 'searchEmpty' : 'inventory.empty')}</div>}
      <div className="skills-table list-view">
        {items.map(skill => <LocalSkillRow key={skill.path} skill={skill} inventory={inventory} disabled={loading}/>)}
      </div>
    </div>
  </>
}

type ExplorePageProps = DiscoveryProps & {
  featuredSkills: FeaturedSkillDto[]
  featuredLoading: boolean
  exploreFilter: string
  searchResults: OnlineSkillDto[]
  searchLoading: boolean
  managedSkills: ManagedSkill[]
  onExploreFilterChange: (value: string) => void
  onInstallSkill: (sourceUrl: string, skillName?: string) => void
  onOpenManualAdd: (tab?: 'git' | 'local') => void
  t: TFunction
}

function formatCount(n: number): string {
  if (n >= 1000000) return `${(n / 1000000).toFixed(1)}M`
  if (n >= 1000) return `${(n / 1000).toFixed(1)}K`
  return String(n)
}

const ExplorePage = ({
  inventory, plan, onReviewImport, onOpenScanSettings,
  featuredSkills,
  featuredLoading,
  exploreFilter,
  searchResults,
  searchLoading,
  managedSkills,
  loading,
  onExploreFilterChange,
  onInstallSkill,
  onOpenManualAdd,
  t,
}: ExplorePageProps) => {
  const [discover, setDiscover] = useState(false)
  const filteredSkills = useMemo(() => {
    if (!exploreFilter.trim()) return featuredSkills
    const lower = exploreFilter.toLowerCase()
    return featuredSkills.filter(
      (s) =>
        s.name.toLowerCase().includes(lower) ||
        s.summary.toLowerCase().includes(lower),
    )
  }, [featuredSkills, exploreFilter])

  const deduplicatedResults = useMemo(() => {
    const featuredNames = new Set(filteredSkills.map((s) => s.name.toLowerCase()))
    return searchResults.filter((s) => !featuredNames.has(s.name.toLowerCase()))
  }, [searchResults, filteredSkills])

  const isSearchActive = exploreFilter.trim().length >= 2

  // Check if a skill is already installed by matching name + source (case-insensitive)
  const installedSkillKeys = useMemo(() => {
    const keys = new Set<string>()
    for (const skill of managedSkills) {
      const source = (skill.source_ref ?? '')
        .replace('https://github.com/', '')
        .replace(/\.git$/, '')
        .split('/tree/')[0]
        .toLowerCase()
      keys.add(`${skill.name.toLowerCase()}|${source}`)
    }
    return keys
  }, [managedSkills])

  const isInstalled = (skillName: string, source: string) => {
    const normalizedSource = source
      .replace('https://github.com/', '')
      .replace(/\.git$/, '')
      .split('/tree/')[0]
      .toLowerCase()
    return installedSkillKeys.has(`${skillName.toLowerCase()}|${normalizedSource}`)
  }

  return (
    <div className="explore-page">
      <div className="explore-tabs" role="tablist" aria-label={t('addSkills')}>
        <button className={discover ? '' : 'active'} type="button" role="tab" aria-selected={!discover} onClick={() => setDiscover(false)}>
          {t('exploreTabs.online')}
        </button>
        <button type="button" className={discover ? 'active' : ''} role="tab" aria-selected={discover}
          onClick={() => setDiscover(true)}>
          {t('inventory.discover')} ({inventory.items.length})
        </button>
        <button type="button" role="tab" aria-selected="false" onClick={() => onOpenManualAdd('git')}>
          {t('exploreTabs.git')}
        </button>
        <button type="button" role="tab" aria-selected="false" onClick={() => onOpenManualAdd('local')}>
          {t('exploreTabs.local')}
        </button>
      </div>
      {discover ? <LocalDiscovery inventory={inventory} plan={plan} loading={loading} t={t}
        onReviewImport={onReviewImport} onOpenScanSettings={onOpenScanSettings}/> : <>
      <div className="explore-hero">
        <div className="explore-search-row">
          <div className="explore-search-wrap">
            <Search size={16} className="explore-search-icon" />
            <input
              className="explore-search-input"
              placeholder={t('exploreFilterPlaceholder')}
              value={exploreFilter}
              onChange={(e) => onExploreFilterChange(e.target.value)}
            />
          </div>
          <button
            className="btn btn-secondary explore-manual-btn"
            type="button"
            onClick={() => onOpenManualAdd('git')}
            disabled={loading}
          >
            <Plus size={15} />
            {t('manualAdd')}
          </button>
        </div>
        <div className="explore-source-label">
          {t('exploreSourceHint')}
        </div>
      </div>

      <div className="explore-scroll">
        {/* Featured section */}
        {featuredLoading ? (
          <div className="explore-loading">{t('exploreLoading')}</div>
        ) : (
          <>
            {isSearchActive && filteredSkills.length > 0 && (
              <div className="explore-section-title">{t('exploreFeaturedTitle')}</div>
            )}
            {filteredSkills.length > 0 ? (
              <div className="explore-grid">
                {filteredSkills.map((skill) => {
                  const installed = isInstalled(skill.name, skill.source_url)
                  return (
                    <div key={skill.slug} className="explore-card">
                      <div className="explore-card-top">
                        <div className="explore-card-info">
                          <div className="explore-card-name">{skill.name}</div>
                          <div className="explore-card-author">
                            {skill.source_url
                              .replace('https://github.com/', '')
                              .split('/tree/')[0]}
                          </div>
                        </div>
                        {installed ? (
                          <span className="explore-btn-installed">
                            {t('status.installed')}
                          </span>
                        ) : (
                          <button
                            className="explore-btn-install"
                            type="button"
                            disabled={loading}
                            onClick={() => onInstallSkill(skill.source_url)}
                          >
                            {t('install')}
                          </button>
                        )}
                      </div>
                      <div className="explore-card-desc">{skill.summary}</div>
                      <div className="explore-card-bottom">
                        <div className="explore-card-stats">
                          <span className="explore-stat">
                            <Star size={12} />
                            {formatCount(skill.stars)}
                          </span>
                        </div>
                      </div>
                    </div>
                  )
                })}
              </div>
            ) : !isSearchActive ? (
              <div className="explore-empty">{t('exploreEmpty')}</div>
            ) : null}

            {/* Online search results */}
            {isSearchActive && (
              <>
                <div className="explore-section-title">{t('exploreOnlineTitle')}</div>
                {searchLoading ? (
                  <div className="explore-loading">{t('searchLoading')}</div>
                ) : deduplicatedResults.length > 0 ? (
                  <div className="explore-grid">
                    {deduplicatedResults.map((skill) => {
                      const installed = isInstalled(skill.name, skill.source_url)
                      return (
                        <div key={skill.source} className="explore-card">
                          <div className="explore-card-top">
                            <div className="explore-card-info">
                              <div className="explore-card-name">{skill.name}</div>
                              <div className="explore-card-author">{skill.source}</div>
                            </div>
                            {installed ? (
                              <span className="explore-btn-installed">
                                {t('status.installed')}
                              </span>
                            ) : (
                              <button
                                className="explore-btn-install"
                                type="button"
                                disabled={loading}
                                onClick={() => onInstallSkill(skill.source_url, skill.name)}
                              >
                                {t('install')}
                              </button>
                            )}
                          </div>
                          <div className="explore-card-bottom">
                            <div className="explore-card-stats">
                              <span className="explore-stat">
                                {formatCount(skill.installs)} installs
                              </span>
                            </div>
                          </div>
                        </div>
                      )
                    })}
                  </div>
                ) : (
                  <div className="explore-empty">{t('searchEmpty')}</div>
                )}
              </>
            )}
          </>
        )}
      </div>
      </>}
    </div>
  )
}

export default memo(ExplorePage)
