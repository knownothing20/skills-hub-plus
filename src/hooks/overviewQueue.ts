// Focus, visibility and import events often arrive in the same turn.
// Preserve the strongest pending request and allow only one IPC at a time.
export type RefreshLevel = 'cached' | 'check' | 'force'

export function overviewQueue(run: (level: RefreshLevel) => Promise<void>) {
  const priority = { cached: 0, check: 1, force: 2 }
  let pending: RefreshLevel | undefined
  let timer: ReturnType<typeof setTimeout> | undefined
  let busy = false
  let paused = false

  function arm() {
    if (busy || paused || !pending) return
    clearTimeout(timer)
    timer = setTimeout(async () => {
      if (busy || paused || !pending) return
      const level = pending
      pending = undefined
      busy = true
      try {
        await run(level)
      } finally {
        busy = false
        arm()
      }
    }, 180)
  }

  return {
    request(level: RefreshLevel = 'cached') {
      if (!pending || priority[level] > priority[pending]) pending = level
      arm()
    },
    pause(value: boolean) {
      paused = value
      if (paused) clearTimeout(timer)
      else arm()
    },
    cancel() {
      clearTimeout(timer)
      pending = undefined
    },
  }
}
