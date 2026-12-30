import { describe, expect, it } from 'vitest'
import { renderToStaticMarkup } from 'react-dom/server'
import { createElement } from 'react'
import type { TFunction } from 'i18next'
import Sidebar from './Sidebar'
import { accountRows, accountState, keyOf } from './accountRules'
import type { ManagedSkill, SkillRootInstanceDto } from './types'

const row = { tool:'test_app', provider:'Example', label:'Profile 4', instance:'Profile 4', exists:true,
  account:{ signed_in:true, user_id:'a' }, skills:['demo'] } as SkillRootInstanceDto
const target = { tool:row.tool, instance:row.instance, status:'ok', scope:'global', role:'copy', target_path:'/example' }
const skill = { enabled:true, name:'demo', targets:[target] } as ManagedSkill

describe('account management', () => {
  it('uses declared capabilities and keeps identical names in separate apps independent', () => {
    const another = { ...row, tool: 'new_app', provider: 'Another App' }
    const folder = { ...row, manual: true, tool: 'folder_account_123', provider:'Manual', instance:'' }
    expect(accountRows([row, another, folder, {...row, provider:null}])).toEqual([row, another, folder])
    expect(keyOf(another)).not.toEqual(keyOf(row))
    expect(accountState(skill, another).recorded).toBe(false)
    expect(accountState(skill, folder).recorded).toBe(false)
  })
  it('keeps default, secondary, project and local entries separate', () => {
    expect(accountState(skill,row)).toMatchObject({ state:'synced', editable:true })
    expect(accountState(skill,{...row,instance:''})).toMatchObject({ state:'local', editable:false })
    expect(accountState(skill,{...row,instance:'Profile 5',skills:[]})).toMatchObject({ state:'off', recorded:false })
    expect(accountState(skill,{...row,skills:[]})).toMatchObject({ state:'missing', recorded:true })
    expect(accountState({...skill,targets:[{...skill.targets[0],scope:'project'}]},row).editable).toBe(false)
  })
  it('protects originals and accounts that changed or signed out', () => {
    expect(accountState({...skill,targets:[{...skill.targets[0],role:'owner'}]},row).editable).toBe(false)
    const offline = {...row,account:{...row.account,user_id:'',signed_in:false}}
    expect(keyOf(offline)).not.toEqual(keyOf(row))
    expect(accountState(skill,offline).editable).toBe(false)
    expect(accountRows([row,{...row,label:''},{...row,tool:'other',provider:null}])).toEqual([row])
  })
  it('exposes both management destinations in expanded and collapsed navigation', () => {
    const noop = () => undefined
    for (const collapsed of [true,false]) {
      const html = renderToStaticMarkup(createElement(Sidebar, {
        activeView:'manage', managementTab:'bots', collapsed, botCount:10, accountCount:2,
        skillCount:51, tagCount:0, toolCount:54, onToggleCollapsed:noop, onOpenSettings:noop,
        onViewChange:noop, onManagementTabChange:noop, t:((key:string) => key) as TFunction,
      }))
      expect(html).toContain('manageTabs.bots')
      expect(html).toContain('manageTabs.accounts')
      expect(html).toContain('usage.title')
      expect(html.includes('<em>10</em>')).toBe(!collapsed)
    }
  })
})
