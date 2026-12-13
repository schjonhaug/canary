export const DEFAULT_SYNC_INTERVAL_MS = 60_000

/**
 * Dashboard polling interval in milliseconds.
 * Configured at build time with NEXT_PUBLIC_SYNC_INTERVAL; falls back to 60 seconds.
 */
export function getSyncIntervalMs(): number {
  const configured = Number(process.env.NEXT_PUBLIC_SYNC_INTERVAL)
  return Number.isFinite(configured) && configured > 0 ? configured : DEFAULT_SYNC_INTERVAL_MS
}
