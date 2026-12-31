import { createHash } from 'node:crypto'
import { readFileSync } from 'node:fs'
import { describe, expect, it } from 'vitest'

const root = new URL('../docs/contracts/bot-runtime-manifest-v1/', import.meta.url)
const read = file => readFileSync(new URL(file, root))
const json = file => JSON.parse(read(file).toString('utf8'))
const sha = bytes => createHash('sha256').update(bytes).digest('hex')
const botKey = (id, folder) => sha(['Orca', id, folder].join('\0'))
const expected = json('success.json')
const bot = json('bot/bot.json')
const [skill] = expected.skills
const native = 'bot/skills/demo/SKILL.md'

// Synthetic receipt comparison only. A successful invocation or a manifest
// without an observed source AND bytes is not evidence of what ran.
function evidence(source, bytes, current = bot, folder = expected.folder) {
  if (!source || !bytes || !current.id || !current.agent) return 'unverified'
  if (current.id !== expected.botId || folder !== expected.folder || current.agent !== expected.engine) {
    return 'mismatch'
  }
  return source === expected.folder + '/' + skill.relativePath && sha(bytes) === skill.sha256
    ? 'matched'
    : 'mismatch'
}

describe('Orca v1 provider/consumer fixtures', () => {
  it('pins the entire wire object, raw byte digest and role selector', () => {
    const bytes = read(native)
    expect(expected).toStrictEqual({
      schemaVersion: 1,
      app: 'Orca',
      botKey: botKey(bot.id, 'bot'),
      botId: bot.id,
      folder: 'bot',
      engine: bot.agent,
      revision: '1',
      skills: [{
        name: 'demo', version: '4.2.0', relativePath: 'skills/demo/SKILL.md', sha256: sha(bytes),
      }],
    })
    expect(bytes.toString('utf8')).toContain('version: "4.2.0"')
    expect(sha(bytes.toString('utf8').replaceAll('\n', '\r\n'))).not.toBe(skill.sha256)
  })

  it('keeps Bot identity independent of engine, model and display name', () => {
    const other = json('bot-2/bot.json')
    expect(bot.name).toBe(other.name)
    expect(botKey(other.id, 'bot-2')).not.toBe(expected.botKey)
    expect(botKey(bot.id, 'bot-2')).not.toBe(expected.botKey)
    const changed = { ...bot, agent: 'mock-engine', model: 'mock-b' }
    expect(botKey(changed.id, 'bot')).toBe(expected.botKey)
    expect(changed.agent).not.toBe(expected.engine)
  })

  it('requires current role and engine even when the bytes are identical', () => {
    const bytes = read(native)
    expect(evidence(native, bytes, { ...bot, model: 'mock-b' })).toBe('matched')
    expect(evidence(native, bytes, { ...bot, agent: 'other-engine' })).toBe('mismatch')
    expect(evidence(native, bytes, json('bot-2/bot.json'))).toBe('mismatch')
    expect(evidence(native, bytes, bot, 'bot-2')).toBe('mismatch')
    for (const dir of ['.opencode', '.agents', '.claude']) {
      expect(evidence('bot/' + dir + '/' + skill.relativePath, bytes)).toBe('mismatch')
    }
  })

  it('distinguishes static predictions from actual source and byte evidence', () => {
    expect(evidence()).toBe('unverified')
    expect(evidence(native)).toBe('unverified')
    expect(evidence(native, read(native))).toBe('matched')
    const old = 'public/' + skill.relativePath
    expect(evidence(old, read(old))).toBe('mismatch')
    expect(evidence(old, read(native))).toBe('mismatch')
    const modified = read('mutated/' + skill.relativePath)
    expect(modified.toString('utf8')).toContain('version: "' + skill.version + '"')
    expect(evidence(native, modified)).toBe('mismatch')
  })

  it('pins empty stdout on denial, including a same-name unassigned role', () => {
    const denials = json('rejections.json')
    expect(denials.find(c => c.scenario === 'wrong-role').args)
      .toEqual(['--app', 'Orca', '--bot', botKey(json('bot-2/bot.json').id, 'bot-2')])
    for (const denial of denials) {
      expect(denial.exitCode).toBe(1)
      expect(denial.stdout).toBe('')
      if (denial.replaceEntry) expect(sha(read(denial.replaceEntry))).not.toBe(skill.sha256)
    }
  })
})
