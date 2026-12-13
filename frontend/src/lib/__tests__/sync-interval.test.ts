import { DEFAULT_SYNC_INTERVAL_MS, getSyncIntervalMs } from '../sync-interval'

describe('getSyncIntervalMs', () => {
  const original = process.env.NEXT_PUBLIC_SYNC_INTERVAL

  afterEach(() => {
    if (original === undefined) {
      delete process.env.NEXT_PUBLIC_SYNC_INTERVAL
    } else {
      process.env.NEXT_PUBLIC_SYNC_INTERVAL = original
    }
  })

  it('defaults to 60 seconds', () => {
    delete process.env.NEXT_PUBLIC_SYNC_INTERVAL
    expect(getSyncIntervalMs()).toBe(DEFAULT_SYNC_INTERVAL_MS)
    expect(DEFAULT_SYNC_INTERVAL_MS).toBe(60_000)
  })

  it('uses a configured interval in milliseconds', () => {
    process.env.NEXT_PUBLIC_SYNC_INTERVAL = '30000'
    expect(getSyncIntervalMs()).toBe(30_000)
  })

  it.each(['', '0', '-5', 'soon'])('ignores invalid value %p', (value) => {
    process.env.NEXT_PUBLIC_SYNC_INTERVAL = value
    expect(getSyncIntervalMs()).toBe(DEFAULT_SYNC_INTERVAL_MS)
  })
})
