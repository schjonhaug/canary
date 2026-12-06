'use client'

import { createContext, useContext, type ReactNode } from 'react'
import { useLocale } from 'next-intl'

const FormatLocaleContext = createContext<string | null>(null)

/**
 * Provides the locale for date and number formatting. It is resolved on the
 * server (see `resolveFormatLocale`) so server and client render the same
 * strings and hydration stays stable.
 */
export function FormatLocaleProvider({ formatLocale, children }: { formatLocale: string; children: ReactNode }) {
  return <FormatLocaleContext.Provider value={formatLocale}>{children}</FormatLocaleContext.Provider>
}

/**
 * Locale for `Intl`/`toLocale*` formatting. Use `useLocale()` from next-intl
 * for anything language-based instead (translations, relative time wording).
 */
export function useFormatLocale(): string {
  const uiLocale = useLocale()
  return useContext(FormatLocaleContext) ?? uiLocale
}
