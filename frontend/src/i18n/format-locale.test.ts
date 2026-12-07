import { parseAcceptLanguage, resolveFormatLocale } from './format-locale'

describe('resolveFormatLocale', () => {
  it('uses a regional variant of the UI language from the browser', () => {
    expect(resolveFormatLocale('en-US', ['en-GB', 'en'])).toBe('en-GB')
    expect(resolveFormatLocale('en-US', ['en-AU'])).toBe('en-AU')
    expect(resolveFormatLocale('fr-FR', ['fr-CA', 'fr'])).toBe('fr-CA')
    expect(resolveFormatLocale('pt-BR', ['pt-PT'])).toBe('pt-PT')
  })

  it('formats en-GB dates day-first', () => {
    const formatLocale = resolveFormatLocale('en-US', ['en-GB'])
    const date = new Date(Date.UTC(2026, 11, 6, 12))
    expect(date.toLocaleDateString(formatLocale, { timeZone: 'UTC' })).toBe('06/12/2026')
  })

  it('treats Norwegian subtags as the same language', () => {
    expect(resolveFormatLocale('nb', ['nn-NO'])).toBe('nn-NO')
    expect(resolveFormatLocale('nb', ['no-NO'])).toBe('no-NO')
  })

  it('skips variants of other languages', () => {
    expect(resolveFormatLocale('de-DE', ['en-GB', 'de-AT'])).toBe('de-AT')
    expect(resolveFormatLocale('ja', ['en-GB'])).toBe('ja')
  })

  it('skips tags without a region so the UI locale region is kept', () => {
    expect(resolveFormatLocale('es-419', ['es'])).toBe('es-419')
    expect(resolveFormatLocale('en-US', ['en'])).toBe('en-US')
    expect(resolveFormatLocale('es-419', ['es-Latn'])).toBe('es-419')
    expect(resolveFormatLocale('es-419', ['es-Latn', 'es-MX'])).toBe('es-MX')
  })

  it('canonicalizes casing and ignores malformed tags', () => {
    expect(resolveFormatLocale('en-US', ['en-gb'])).toBe('en-GB')
    expect(resolveFormatLocale('en-US', ['en-!!', 'en-IE'])).toBe('en-IE')
  })

  it('falls back to the UI locale without browser preferences', () => {
    expect(resolveFormatLocale('sv', [])).toBe('sv')
  })
})

describe('parseAcceptLanguage', () => {
  it('orders tags by quality', () => {
    expect(parseAcceptLanguage('en;q=0.8, en-GB;q=0.9, fr;q=0.1')).toEqual(['en-GB', 'en', 'fr'])
  })

  it('returns an empty list for a missing header', () => {
    expect(parseAcceptLanguage(null)).toEqual([])
  })
})
