import { describe, expect, it } from 'vitest'
import type { BotOverview, BotRules, ManagedBot, ManagedSkill, SkillRootInstanceDto } from './types'
import { cellFor, groupTargets, groupsFor } from './quickRules'
import { assigned } from './botRules'

const skill = { enabled:true, id:'s', name:'demo', targets:[] } as unknown as ManagedSkill
const row = { tool:'app1', provider:'First', label:'Profile 2', instance:'Profile 2', exists:true,
  account:{ signed_in:true, user_id:'alpha', display_name:'One' }, skills:[] } as unknown as SkillRootInstanceDto
const bot: ManagedBot = { key:'bot1', name:'One', provider:'First', manual:false,
  folder:'bot1', engine:'agent', local:{}, states:{}, rules:{follow:true, include:['other'], exclude:[]} }
const data: BotOverview = { revision:7, skipped:0, offline:0, shared:['s'],
  skills:[{id:'s',name:'demo',ready:true,folder_ready:false,version:null,codex:false},
    {id:'other',name:'other',ready:true,folder_ready:false,version:null,codex:false}], bots:[bot] }
const member = groupTargets([], data)[0].members[0]

describe('skill-first assignments', () => {
  it('groups together on home and splits each dedicated view by capability', () => {
    const groups = groupTargets([row,{...row, tool:'app2', provider:'Second'}, {...row,provider:null}],
      {...data, bots:[bot,{...bot,key:'other',provider:'Third'}]})
    expect(groups[0].members.map(m => m.kind)).toEqual(['account','bot'])
    expect(groupsFor(groups,'account').map(g=>g.provider)).toEqual(['First','Second'])
    expect(groupsFor(groups,'bot').map(g=>g.provider)).toEqual(['First','Third'])
    expect(groupsFor(groups,'bot')[0].members).toHaveLength(1)
  })

  it('addresses only the selected same-name account and carries its recorded state', () => {
    const second = {...row,instance:'Profile 3',label:'Profile 3',account:{...row.account,user_id:'beta'}}
    const accounts = groupTargets([row,second],null)[0].members
    expect(accounts[0].id).not.toBe(accounts[1].id)
    const cell=cellFor(skill,accounts[1],null)
    expect(cell.command).toBe('set_account_skill')
    expect(cell.change).toEqual({tool:'app1', label:'Profile 3',user_id:'beta',skill_id:'s',assign:true,expected_target:false})
  })

  it('rejects local files, offline accounts and originals', () => {
    const local = { ...row,skills:['demo'] }
    const [a, b] = groupTargets([local,{ ...row,exists:false }],null)[0].members
    for (const item of [a,b]) expect(cellFor(skill,item,null).editable).toBe(false)
    const original = { ...skill, targets:[{tool:row.tool,instance:row.instance,scope:'global',role:'owner',status:'ok',mode:'copy',target_path:'demo'}] }
    expect(cellFor(original,a,null)).toMatchObject({on:true,editable:false})
  })

  it('excludes only this bot and restores inheritance on the next click', () => {
    const cell = cellFor(skill,member,data)
    expect(cell.change).toEqual({scope:'bot',key:'bot1',revision:7,rules:{follow:true,include:['other'],exclude:['s']}})
    if (!cell.change.rules || member.kind !== 'bot') throw Error('wrong member')
    const next = cellFor(skill,{...member,bot:{...bot,rules:cell.change.rules}},data)
    expect(next.change).toMatchObject({rules:bot.rules})
    expect(data.shared).toEqual(['s'])
  })

  it('keeps unrelated rules and switches exactly one effective assignment', () => {
    for (const follow of [false,true]) for (const shared of [[],['s']]) {
      for (const mode of ['include','exclude','inherit']) {
        const rules:BotRules = {follow,include:mode==='include'?['other','s']:['other'],exclude:mode==='exclude'?['s']:[]}
        const m = groupTargets([],{...data,bots:[{...bot,rules}]})[0].members[0]
        const cell = cellFor(skill,m,{...data,shared})
        if (!cell.change.rules) throw Error('expected bot')
        expect(assigned(cell.change.rules,shared,'s')).toBe(!cell.on)
        expect(cell.change.rules.include).toContain('other')
        expect(cell.change.rules.follow).toBe(follow)
      }
    }
  })

  it('checks source readiness by provider, protects conflicts and disabled skills', () => {
    for (const changed of [{manual:true,rules:{...bot.rules,follow:false}}, {states:{s:'conflict' as const}}]) {
      const m = groupTargets([],{...data,bots:[{...bot,...changed}]})[0].members[0]
      expect(cellFor(skill,m,data).editable).toBe(false)
    }
    expect(cellFor({...skill,enabled:false},member,data).editable).toBe(false)
  })
})
