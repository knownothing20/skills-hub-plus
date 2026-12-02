import type { TFunction } from 'i18next'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { copyPathToClipboard } from './clipboardPath'

// toast 是副作用，这里只关心「有没有被调用」，不关心渲染。
const success = vi.fn()
const error = vi.fn()
vi.mock('sonner', () => ({
  toast: {
    success: (...args: unknown[]) => success(...args),
    error: (...args: unknown[]) => error(...args),
  },
}))

const translate = ((key: string) => key) as TFunction

/**
 * 这套用例跑在 node 环境（仓库没装 jsdom / happy-dom，现有组件测试都是
 * `renderToStaticMarkup`，不需要真 DOM）。但复制兜底路径要 createElement
 * 一个 textarea，所以这里手工造一个最小的 document / navigator。
 *
 * 刻意不引 jsdom：为一个 12 行的兜底逻辑加一个 5MB 的测试依赖不划算。
 */
type FakeTextarea = {
  value: string
  style: Record<string, string>
  setAttribute: (name: string, value: string) => void
  select: () => void
}

function stubDom(options: { execCommandResult: boolean }) {
  const appended: FakeTextarea[] = []
  const removed: FakeTextarea[] = []

  const textarea: FakeTextarea = {
    value: '',
    style: {},
    setAttribute: vi.fn(),
    select: vi.fn(),
  }

  const fakeDocument = {
    createElement: vi.fn(() => textarea),
    execCommand: vi.fn(() => options.execCommandResult),
    body: {
      appendChild: vi.fn((node: FakeTextarea) => {
        appended.push(node)
        return node
      }),
      removeChild: vi.fn((node: FakeTextarea) => {
        removed.push(node)
        return node
      }),
    },
  }

  vi.stubGlobal('document', fakeDocument)
  return { fakeDocument, textarea, appended, removed }
}

/** 让 navigator.clipboard 在这个用例里可用 / 不可用。 */
function stubClipboard(writeText: (() => Promise<void>) | null) {
  vi.stubGlobal(
    'navigator',
    writeText ? { clipboard: { writeText } } : {},
  )
}

describe('copyPathToClipboard', () => {
  beforeEach(() => {
    success.mockClear()
    error.mockClear()
  })

  afterEach(() => {
    vi.unstubAllGlobals()
  })

  it('writes the path through the clipboard API and reports success', async () => {
    const writeText = vi.fn().mockResolvedValue(undefined)
    stubClipboard(writeText)
    stubDom({ execCommandResult: true })

    await copyPathToClipboard('C:\\Users\\leon\\.codex\\skills\\omnibridge', translate)

    expect(writeText).toHaveBeenCalledWith('C:\\Users\\leon\\.codex\\skills\\omnibridge')
    expect(success).toHaveBeenCalledWith('menu.pathCopied')
    expect(error).not.toHaveBeenCalled()
  })

  it('falls back to execCommand when the clipboard API rejects', async () => {
    // WebView2 某些场景会直接拒绝 clipboard 写入；用户点菜单这一刻本身就是
    // 用户手势，兜底路径必须能接住，否则只留下一个「复制失败」让人干瞪眼。
    stubClipboard(() => Promise.reject(new Error('denied')))
    const { fakeDocument, textarea, appended, removed } = stubDom({
      execCommandResult: true,
    })

    await copyPathToClipboard('/tmp/skill', translate)

    expect(fakeDocument.execCommand).toHaveBeenCalledWith('copy')
    expect(textarea.value).toBe('/tmp/skill')
    expect(success).toHaveBeenCalledWith('menu.pathCopied')
    expect(error).not.toHaveBeenCalled()
    // 兜底用的 textarea 必须清理掉，否则会在页面上留一堆隐藏节点
    expect(appended).toHaveLength(1)
    expect(removed).toHaveLength(1)
  })

  it('falls back when the clipboard API is missing entirely', async () => {
    stubClipboard(null)
    const { fakeDocument } = stubDom({ execCommandResult: true })

    await copyPathToClipboard('/tmp/skill', translate)

    expect(fakeDocument.execCommand).toHaveBeenCalledWith('copy')
    expect(success).toHaveBeenCalledWith('menu.pathCopied')
  })

  it('reports a failure when both paths are unavailable', async () => {
    stubClipboard(() => Promise.reject(new Error('denied')))
    const { removed } = stubDom({ execCommandResult: false })

    await copyPathToClipboard('/tmp/skill', translate)

    expect(error).toHaveBeenCalledWith('menu.copyPathFailed')
    expect(success).not.toHaveBeenCalled()
    // 失败时同样要清理
    expect(removed).toHaveLength(1)
  })

  it('refuses an empty path instead of silently copying nothing', async () => {
    const writeText = vi.fn().mockResolvedValue(undefined)
    stubClipboard(writeText)
    stubDom({ execCommandResult: true })

    await copyPathToClipboard('   ', translate)

    expect(writeText).not.toHaveBeenCalled()
    expect(error).toHaveBeenCalledWith('menu.copyPathFailed')
    expect(success).not.toHaveBeenCalled()
  })
})