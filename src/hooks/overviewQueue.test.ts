import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { overviewQueue } from './overviewQueue'

describe('overview queue', () => {
  beforeEach(() => { vi.useFakeTimers() })
  afterEach(() => { vi.useRealTimers() })

  it('merges focus, visibility and list events and preserves an explicit refresh', async () => {
    const read = vi.fn(async () => {})
    const queue = overviewQueue(read)
    queue.request()
    queue.request('force')
    queue.request('check')
    await vi.advanceTimersByTimeAsync(200)
    expect(read.mock.calls).toEqual([['force']])
  })

  it('runs one refresh after a batch, and none while hidden', async () => {
    const read = vi.fn(async () => {})
    const queue = overviewQueue(read)
    queue.pause(true)
    for (let i = 0; i < 100; i++) queue.request()
    await vi.advanceTimersByTimeAsync(500)
    expect(read).not.toHaveBeenCalled()
    queue.pause(false)
    await vi.advanceTimersByTimeAsync(200)
    expect(read).toHaveBeenCalledTimes(1)
    queue.request()
    queue.cancel()
    await vi.advanceTimersByTimeAsync(200)
    expect(read).toHaveBeenCalledTimes(1)
  })

  it('never runs two readers at once and keeps later invalidations', async () => {
    let release = () => {}
    const read = vi.fn(() => new Promise<void>((resolve) => { release = resolve }))
    const queue = overviewQueue(read)
    queue.request()
    await vi.advanceTimersByTimeAsync(200)
    queue.request('check')
    queue.request()
    await vi.advanceTimersByTimeAsync(200)
    expect(read).toHaveBeenCalledTimes(1)
    release()
    await vi.advanceTimersByTimeAsync(200)
    expect(read.mock.calls).toEqual([['cached'], ['check']])
    release()
  })
})
