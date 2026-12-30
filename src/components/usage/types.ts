export interface UsageEvent {
  name: string
  at: number
  app: string
  engine: string | null
  bot: string | null
  account: string | null
  kind: 'loaded' | 'failed' | 'read' | 'test'
  version: string | null
  origin: 'native' | 'global' | 'unknown'
}

export interface UsageSource {
  app: string
  mirrored?: number
  state: 'ok' | 'unavailable' | 'partial' | 'unsupported'
  oldestAt: number | null
  hasMore: boolean
  scanFrom?: number | null
  history?: 'filling' | 'covered' | 'exhausted' | 'paused' | 'capped' | 'files'
}

export interface UsageHint {
  app: string
  account: string
  name: string
  reads: number
}

export interface UsageSnapshot {
  generatedAt: number
  events: UsageEvent[]
  sources: UsageSource[]
  hints?: UsageHint[]
}
