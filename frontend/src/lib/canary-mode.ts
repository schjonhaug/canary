/**
 * Build mode for the Canary frontend.
 *
 * - `self-hosted`: the wallet watcher app shipped to Umbrel, StartOS, myNode and Docker.
 * - `website`: the canarybitcoin.com marketing site. It runs without a backend.
 *
 * `NEXT_PUBLIC_CANARY_MODE` is inlined at build time, so a build serves exactly one mode.
 * Keep this module free of imports: next.config.ts loads it to validate the mode before building.
 */
export const CANARY_MODES = ['self-hosted', 'website'] as const

export type CanaryMode = (typeof CANARY_MODES)[number]

export function parseCanaryMode(value: string | undefined): CanaryMode {
  if (!value) {
    throw new Error(
      'NEXT_PUBLIC_CANARY_MODE is required. Set it in your .env.local file.\n' +
      `Valid values: ${CANARY_MODES.join(', ')}\n\n` +
      'To get started:\n' +
      '  - For the self-hosted app: cp .env.example.self-hosted .env.local\n' +
      '  - For the marketing website: cp .env.example.website .env.local'
    )
  }

  if (!(CANARY_MODES as readonly string[]).includes(value)) {
    throw new Error(
      `Invalid NEXT_PUBLIC_CANARY_MODE: '${value}'. Valid values: ${CANARY_MODES.join(', ')}`
    )
  }

  return value as CanaryMode
}

export function getCanaryMode(): CanaryMode {
  // Read the variable by its full literal name so Next.js can inline it.
  return parseCanaryMode(process.env.NEXT_PUBLIC_CANARY_MODE)
}

export function isWebsiteMode(): boolean {
  return getCanaryMode() === 'website'
}

export function isSelfHostedMode(): boolean {
  return getCanaryMode() === 'self-hosted'
}

export const WEBSITE_PERMANENT_REDIRECT_SOURCES = [
  '/cloud',
  '/private',
  '/sign-up',
  '/sign-up/:path*',
  '/sign-in',
  '/demo',
  '/contact',
  '/forgot-password',
  '/reset-password/:path*',
  '/verify-email/:path*',
  '/subscription',
  '/subscription/:path*',
  '/support',
  '/support/:path*',
] as const

export const WEBSITE_APP_REDIRECT_SOURCES = [
  '/wallets',
  '/wallets/:path*',
  '/settings',
  '/settings/:path*',
  '/sign-out',
] as const

export type WebsiteRedirect =
  | { source: string; destination: '/'; statusCode: 301 }
  | { source: string; destination: '/'; permanent: false }

export function getModeRedirects(mode: CanaryMode): WebsiteRedirect[] {
  if (mode !== 'website') {
    return []
  }

  return [
    ...WEBSITE_PERMANENT_REDIRECT_SOURCES.map((source) => ({
      source,
      destination: '/' as const,
      statusCode: 301 as const,
    })),
    ...WEBSITE_APP_REDIRECT_SOURCES.map((source) => ({
      source,
      destination: '/' as const,
      permanent: false as const,
    })),
  ]
}

