import { useFormatLocale } from '@/hooks/useFormatLocale'
import { formatBitcoinAmount, formatTransactionAmount, formatDateTime, formatBtcAmount } from '@/lib/utils'
import { formatFiatAmount } from '@/lib/currencies'

/**
 * Hook that provides locale-aware formatting functions.
 * Uses the regional formatting locale (see `useFormatLocale`), so dates and
 * numbers follow the visitor's region within the selected UI language.
 */
export function useFormatters() {
  const locale = useFormatLocale()

  return {
    formatBitcoinAmount: (sats: number | null | undefined) =>
      formatBitcoinAmount(sats, locale),
    formatTransactionAmount: (sats: number | null | undefined, eventType?: 'send' | 'receive') =>
      formatTransactionAmount(sats, eventType, locale),
    formatDateTime: (dateTime: string | number) =>
      formatDateTime(dateTime, locale),
    formatFiatAmount: (amount: number, currencyCode: string) =>
      formatFiatAmount(amount, currencyCode, locale),
    formatBtcAmount: (btc: number) =>
      formatBtcAmount(btc, locale),
    formatNumber: (num: number) => num.toLocaleString(locale),
    locale,
  }
}
