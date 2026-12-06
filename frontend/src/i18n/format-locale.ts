import Negotiator from 'negotiator'

// Norwegian has several language subtags that browsers use interchangeably.
const LANGUAGE_ALIASES: Record<string, string> = { nn: 'no', nb: 'no' }

function languageOf(tag: string): string {
  const language = tag.toLowerCase().split('-')[0]
  return LANGUAGE_ALIASES[language] ?? language
}

/**
 * Pick the locale used for formatting dates and numbers.
 *
 * Translations only exist per language (`en-US`, `fr-FR`, ...), but regional
 * formatting (date order, separators) should follow the visitor's region. So
 * when the browser prefers a regional variant of the selected UI language,
 * such as `en-GB` while the UI is in `en-US`, format with that variant.
 * Otherwise fall back to the UI locale.
 *
 * Tags without a region subtag (`en`, `es`, `es-Latn`) are skipped: `Intl`
 * would resolve them to a default region that may differ from the one
 * our translations target (for example `es` formats as Spain, not `es-419`).
 */
export function resolveFormatLocale(uiLocale: string, preferredLocales: readonly string[]): string {
  const uiLanguage = languageOf(uiLocale)

  for (const candidate of preferredLocales) {
    if (languageOf(candidate) !== uiLanguage) continue

    try {
      const [canonical] = Intl.getCanonicalLocales(candidate)
      if (
        canonical &&
        new Intl.Locale(canonical).region &&
        Intl.DateTimeFormat.supportedLocalesOf(canonical).length > 0
      ) {
        return canonical
      }
    } catch {
      // Malformed tag from the header; try the next one.
    }
  }

  return uiLocale
}

/** Parse an Accept-Language header into locale tags, most preferred first. */
export function parseAcceptLanguage(acceptLanguage: string | null): string[] {
  if (!acceptLanguage) return []
  try {
    return new Negotiator({ headers: { 'accept-language': acceptLanguage } }).languages()
  } catch {
    return []
  }
}
