"use client"

import { AlertCircle } from "lucide-react"
import { Alert, AlertDescription, AlertTitle } from "@/components/ui/alert"
import { useFormatters } from "@/hooks/useFormatters"
import type { Wallet } from "@/types"

interface WalletDetailWarningBannersProps {
  wallet: Wallet
  isConnected: boolean
  error: string | null
  lastUpdate: number | null
  t: (key: string, params?: Record<string, string | number>) => string
}

export function WalletDetailWarningBanners({
  wallet,
  isConnected,
  error,
  lastUpdate,
  t,
}: WalletDetailWarningBannersProps) {
  const { locale } = useFormatters()
  return (
    <>
      {/* Connection Warning Banner */}
      {(!isConnected || (error && wallet)) && (
        <Alert variant="destructive" className="mb-6">
          <AlertCircle className="h-4 w-4" />
          <AlertTitle>{t("connectionLost.title")}</AlertTitle>
          <AlertDescription>
            {t("connectionLost.description")}
            {lastUpdate && (
              <span className="block mt-1 text-xs">
                {t("connectionLost.lastUpdated", {
                  time: new Date(lastUpdate * 1000).toLocaleString(locale),
                })}
              </span>
            )}
          </AlertDescription>
        </Alert>
      )}

    </>
  )
}
