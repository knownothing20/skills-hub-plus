import { useState } from 'react'
import { FolderOpen, Plus, X } from 'lucide-react'
import type { TFunction } from 'i18next'
import { invokeTauri } from '../../hooks/useTauriInvoke'

type Kind = 'account' | 'bot'
type Folder = { key: string; kind: Kind; provider: string; name: string; root: string }
type Props = { kind: Kind; t: TFunction; disabled: boolean; onChanged: (key: string) => void }

export default function FolderTargets({ kind, t, disabled, onChanged }: Props) {
  const [expanded, setExpanded] = useState(false)
  const [folders, setFolders] = useState<Folder[]>([])
  const [provider, setProvider] = useState('')
  const [name, setName] = useState('')
  const [root, setRoot] = useState('')
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState('')

  async function perform(action: () => Promise<void>) {
    setBusy(true)
    setError('')
    try { await action() }
    catch (e) {
      const reason = String(e)
      const key = ['FOLDER_ASSIGNED','FOLDER_OVERLAP','FOLDER_DUPLICATE','FOLDER_LABEL']
        .find(code => reason.includes(code))
      setError(t('folders.' + (key ?? 'failed')))
    } finally { setBusy(false) }
  }

  const toggle = () => {
    if (expanded) { setExpanded(false); return }
    setExpanded(true)
    void perform(async () => {
      const all = await invokeTauri<Folder[]>('list_managed_folders')
      setFolders(all.filter(f => f.kind === kind))
    })
  }
  const choose = () => perform(async () => {
    const { open } = await import('@tauri-apps/plugin-dialog')
    const path = await open({ directory: true, multiple: false })
    if (typeof path === 'string') setRoot(path)
  })
  const add = () => perform(async () => {
    const folder = await invokeTauri<Folder>('register_managed_folder', {
      input: { kind, provider: provider.trim(), name: name.trim(), root: root.trim() },
    })
    setExpanded(false)
    setName('')
    setRoot('')
    onChanged(folder.key)
  })
  const remove = (key: string) => perform(async () => {
    await invokeTauri('unregister_managed_folder', { key })
    setFolders(list => list.filter(f => f.key !== key))
    onChanged('')
  })

  return <div className="folder-targets">
    <button type="button" aria-expanded={expanded} onClick={toggle} disabled={busy || disabled}>
      {expanded ? <X size={15}/> : <Plus size={15}/>}
      {t(expanded ? 'folders.close' : kind === 'bot' ? 'folders.addBot' : 'folders.addAccount')}
    </button>
    {expanded && <fieldset disabled={busy || disabled}>
      <p>{t(kind === 'bot' ? 'folders.botHint' : 'folders.accountHint')}</p>
      <div className="folder-fields">
        <label>{t('folders.provider')}<input maxLength={80} value={provider} onChange={e => setProvider(e.target.value)} /></label>
        <label>{t(kind === 'bot' ? 'folders.botName' : 'folders.accountName')}<input maxLength={80} value={name} onChange={e => setName(e.target.value)} /></label>
        <label>{t('folders.root')}<input value={root} onChange={e => setRoot(e.target.value)} /></label>
        <button type="button" onClick={choose}><FolderOpen size={15}/>{t('folders.choose')}</button>
        <button type="button" className="orca-save" onClick={add} disabled={!provider.trim() || !name.trim() || !root.trim()}>{t('folders.register')}</button>
      </div>
      {error && <p className="orca-warning" role="alert">{error}</p>}
      {folders.length > 0 && <p>{t('folders.registered')}</p>}
      {folders.map(f => <div className="folder-record" key={f.key}>
        <span><strong>{f.provider} · {f.name}</strong> {f.root}</span>
        <button type="button" onClick={() => remove(f.key)}>{t('folders.remove')}</button>
      </div>)}
    </fieldset>}
  </div>
}
