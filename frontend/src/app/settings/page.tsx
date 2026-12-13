"use client"

import { useAuth } from "@/contexts/auth-context"
import { LoadingSpinner } from "@/components/ui/loading-spinner"
import { useTranslations } from "next-intl"
import { useUserPreferences } from "@/hooks/useUserPreferences"
import { RegionalSettings } from "@/components/settings/regional-settings"
import { ThemeSettings } from "@/components/settings/theme-settings"
import { TxExplorerSettings } from "@/components/settings/tx-explorer-settings"
import { NotificationMethodSettings } from "@/components/settings/notification-method-settings"

export default function SettingsPage() {
  const t = useTranslations("settings")
  const tCommon = useTranslations("common")
  const { isAuthenticated, isLoading: authLoading } = useAuth()

  const preferences = useUserPreferences({ isAuthenticated })

  // Show loading state while auth is loading
  if (authLoading) {
    return (
      <div className="flex h-screen items-center justify-center">
        <div className="text-center">
          <LoadingSpinner size="lg" className="mx-auto" />
          <p className="mt-4 text-gray-600">{tCommon("loading")}</p>
        </div>
      </div>
    )
  }

  return (
    <div className="space-y-6">
      <h2 className="text-2xl font-semibold">{t("title")}</h2>

      <div className="max-w-4xl space-y-6">
        <ThemeSettings />

        <RegionalSettings
          currentLocale={preferences.currentLocale}
          selectedCurrency={preferences.selectedCurrency}
          isUpdatingCurrency={preferences.isUpdatingCurrency}
          onLanguageChange={preferences.handleLanguageChange}
          onCurrencyChange={preferences.handleCurrencyChange}
        />

        <TxExplorerSettings
            explorers={preferences.availableTxExplorers}
            selectedExplorerId={preferences.selectedTxExplorerId}
            savedExplorerId={preferences.savedTxExplorerId}
            customExplorerUrl={preferences.customTxExplorerUrl}
            savedCustomExplorerUrl={preferences.savedCustomTxExplorerUrl}
            settingsError={preferences.txExplorerSettingsError}
            isUpdating={preferences.isUpdatingTxExplorer}
            onExplorerChange={preferences.handleTxExplorerChange}
            onCustomExplorerUrlChange={preferences.setCustomTxExplorerUrl}
            onCustomExplorerSave={preferences.handleCustomTxExplorerSave}
          />

        <NotificationMethodSettings
            ntfyServerUrl={preferences.ntfyServerUrl}
            onNtfyServerUrlChange={preferences.setNtfyServerUrl}
            ntfyServers={preferences.availableNtfyServers}
            selectedNtfyServerId={preferences.selectedNtfyServerId}
            onNtfyServerChange={preferences.handleNtfyServerChange}
            userPreferences={preferences.userPreferences}
            ntfyAuthType={preferences.ntfyAuthType}
            onNtfyAuthTypeChange={preferences.setNtfyAuthType}
            ntfyAccessToken={preferences.ntfyAccessToken}
            onNtfyAccessTokenChange={preferences.setNtfyAccessToken}
            ntfyUsername={preferences.ntfyUsername}
            onNtfyUsernameChange={preferences.setNtfyUsername}
            ntfyPassword={preferences.ntfyPassword}
            onNtfyPasswordChange={preferences.setNtfyPassword}
            hasAnyNtfyChanges={preferences.hasAnyNtfyChanges}
            isUpdatingNtfySettings={preferences.isUpdatingNtfySettings}
            ntfySettingsError={preferences.ntfySettingsError}
            ntfySettingsSuccess={preferences.ntfySettingsSuccess}
            onNtfySettingsSave={preferences.handleNtfySettingsSave}
            onClearNtfySettingsErrors={preferences.clearNtfySettingsErrors}
          />
      </div>
    </div>
  )
}
