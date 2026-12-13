import {
  getModeRedirects,
  parseCanaryMode,
  WEBSITE_APP_REDIRECT_SOURCES,
  WEBSITE_PERMANENT_REDIRECT_SOURCES,
} from '../canary-mode'

describe('canary-mode', () => {
  it('accepts self-hosted and website modes', () => {
    expect(parseCanaryMode('self-hosted')).toBe('self-hosted')
    expect(parseCanaryMode('website')).toBe('website')
  })

  it('rejects missing, removed cloud, or unknown modes', () => {
    expect(() => parseCanaryMode(undefined)).toThrow(/NEXT_PUBLIC_CANARY_MODE is required/)
    expect(() => parseCanaryMode('')).toThrow(/NEXT_PUBLIC_CANARY_MODE is required/)
    expect(() => parseCanaryMode('cloud')).toThrow(/Invalid NEXT_PUBLIC_CANARY_MODE: 'cloud'/)
    expect(() => parseCanaryMode('private')).toThrow(/Invalid NEXT_PUBLIC_CANARY_MODE: 'private'/)
  })

  it('returns no redirects in self-hosted mode', () => {
    expect(getModeRedirects('self-hosted')).toEqual([])
  })

  it('redirects retired Cloud/auth routes permanently (301) and app routes to / in website mode', () => {
    const redirects = getModeRedirects('website')

    for (const source of WEBSITE_PERMANENT_REDIRECT_SOURCES) {
      expect(redirects).toContainEqual({
        source,
        destination: '/',
        statusCode: 301,
      })
    }

    for (const source of WEBSITE_APP_REDIRECT_SOURCES) {
      expect(redirects).toContainEqual({
        source,
        destination: '/',
        permanent: false,
      })
    }

    expect(redirects).toHaveLength(
      WEBSITE_PERMANENT_REDIRECT_SOURCES.length + WEBSITE_APP_REDIRECT_SOURCES.length,
    )
  })
})
