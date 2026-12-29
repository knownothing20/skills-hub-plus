import { useCallback, useEffect, useRef, useState } from 'react'
import { listen } from '@tauri-apps/api/event'
import { useTranslation } from 'react-i18next'
import { toast } from 'sonner'
import { invokeTauri, isTauri } from './useTauriInvoke'
import type { LocalSkill } from '../components/skills/types'

export function useLocalInventory(loadManagedSkills: () => Promise<void>) {
  const { t } = useTranslation()
  const [items, setItems] = useState<LocalSkill[]>([])
  const [reading, setReading] = useState(isTauri)
  const [error, setError] = useState('')
  const [writing, setWriting] = useState(false)
  const locked = useRef(false)
  const generation = useRef(0)

  const refresh = useCallback(async () => {
    if (!isTauri) return
    const ticket = ++generation.current
    setReading(true)
    try {
      const next = await invokeTauri<LocalSkill[]>('get_local_inventory')
      if (ticket !== generation.current) return
      setItems(next)
      setError('')
    } catch (err) {
      if (ticket === generation.current) setError(String(err))
    } finally {
      if (ticket === generation.current) setReading(false)
    }
  }, [])

  useEffect(() => {
    if (!isTauri) return
    let active = true
    let unlisten: (() => void) | undefined
    void listen('local-inventory-changed', () => void refresh()).then(stop => {
      if (!active) return stop()
      unlisten = stop
      void refresh()
    }).catch(() => {
      if (active) void refresh()
    })
    return () => {
      active = false
      generation.current++
      unlisten?.()
    }
  }, [refresh])

  async function adopt(skill: LocalSkill) {
    if (locked.current || reading || error || skill.conflict || !items.includes(skill)) return false
    if (skill.kind === 'account' && !skill.identity) return false
    locked.current = true
    setWriting(true)
    try {
      const { path, kind, tool, key, identity } = skill
      await invokeTauri<void>('adopt_local_skill', { path, kind, tool, key, identity })
      setItems(current => current.filter(item => item.path !== path))
      await Promise.all([loadManagedSkills(), refresh()])
      toast.success(t('inventory.adopted', { name: skill.name }))
      return true
    } catch (err) {
      toast.error(t('inventory.failed', { reason: String(err) }))
      await refresh()
      return false
    } finally {
      locked.current = false
      setWriting(false)
    }
  }

  return { items, reading, writing, error, refresh, adopt }
}

export type LocalInventory = ReturnType<typeof useLocalInventory>
