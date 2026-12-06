"use client"

import { useEffect, useState } from "react"
import { useTranslations } from "next-intl"
import { useFormatLocale } from "@/hooks/useFormatLocale"
import { notFound, useSearchParams } from "next/navigation"
import { useAuth } from "@/contexts/auth-context"
import { api } from "@/lib/api"
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "@/components/ui/card"
import { Button } from "@/components/ui/button"
import { Badge } from "@/components/ui/badge"
import { Loader2, CreditCard, Users, Calendar, TrendingUp, Zap, AlertTriangle, Clock, XCircle, UserCheck } from "lucide-react"
import { PlansModal } from "@/components/plans-modal"
import Link from "next/link"
import BillingSuccessPage from "./success"
import BillingCancelPage from "./cancel"

export default function SubscriptionPage() {
  const searchParams = useSearchParams()
  const isSuccess = searchParams.get('success') === 'true'
  const isCancelled = searchParams.get('cancelled') === 'true'

  const t = useTranslations('subscriptionPage')
  const formatLocale = useFormatLocale()
  const tBilling = useTranslations('billing')
  const { user, billingStatus, isLoading, refreshBillingStatus, isSelfHostedMode } = useAuth()
  const [isPortalLoading, setIsPortalLoading] = useState(false)
  const [showUpgradeModal, setShowUpgradeModal] = useState(false)

  useEffect(() => {
    // Only refresh billing status when auth is ready and user is logged in
    if (!isLoading && user) {
      refreshBillingStatus()
    }
  }, [refreshBillingStatus, isLoading, user])

  if (isSelfHostedMode) {
    notFound()
  }

  if (isSuccess) return <BillingSuccessPage />
  if (isCancelled) return <BillingCancelPage />

  const handleManageBilling = async () => {
    if (!billingStatus?.can_manage_billing) return

    try {
      setIsPortalLoading(true)
      const { url } = await api.createCustomerPortalSession(window.location.origin + '/subscription')
      window.location.href = url
    } catch (error) {
      console.error('Failed to open customer portal:', error)
      alert(t('errors.portalFailed'))
    } finally {
      setIsPortalLoading(false)
    }
  }

  if (isLoading) {
    return (
      <div className="flex items-center justify-center min-h-[400px]">
        <Loader2 className="h-8 w-8 animate-spin text-muted-foreground" />
        <span className="ml-2 text-muted-foreground">{t('loading')}</span>
      </div>
    )
  }

  if (!user) {
    return (
      <div className="space-y-6">
        <h2 className="text-2xl font-semibold">{t('title')}</h2>
        <div className="text-center py-12">
          <p className="text-muted-foreground mb-6">{t('notSignedIn.message')}</p>
          <Button asChild>
            <Link href="/sign-in">{t('notSignedIn.signIn')}</Link>
          </Button>
        </div>
      </div>
    )
  }

  const currentTier = billingStatus?.subscription_tier || user?.subscription_tier || 'personal'
  const limits = billingStatus?.limits
  const isTrialUser = billingStatus?.subscription_status === 'trialing'
  const isCancelledUser = billingStatus?.subscription_status === 'canceled'

  // Calculate days remaining in trial
  const trialDaysRemaining = billingStatus?.trial_ends_at ?
    Math.max(0, Math.ceil((new Date(billingStatus.trial_ends_at).getTime() - new Date().getTime()) / (1000 * 60 * 60 * 24))) : 0

  // Calculate days remaining until subscription ends (for cancelled subscriptions)
  const subscriptionDaysRemaining = billingStatus?.subscription_ends_at ?
    Math.max(0, Math.ceil((new Date(billingStatus.subscription_ends_at).getTime() - new Date().getTime()) / (1000 * 60 * 60 * 24))) : 0

  // Check if limits are exceeded
  const walletCount = billingStatus?.wallet_count ?? 0
  const contactCount = billingStatus?.contact_count ?? 0
  const maxWallets = limits?.max_wallets ?? 1
  const maxContactsPerWallet = limits?.max_contacts_per_wallet ?? null
  const walletsExceeded = maxWallets !== -1 && walletCount > maxWallets
  // Billing status exposes total contacts, not per-wallet distribution, so this is a conservative aggregate-capacity warning.
  const maxTotalContacts =
    maxContactsPerWallet === null || maxContactsPerWallet === -1
      ? -1
      : walletCount * maxContactsPerWallet
  const contactsExceeded = maxTotalContacts !== -1 && contactCount > maxTotalContacts

  return (
    <div className="space-y-6">
      {/* Page Title */}
      <h2 className="text-2xl font-semibold">{t('title')}</h2>

      {/* Current Plan Overview */}
      <Card>
        <CardHeader>
          <div className="flex items-center justify-between">
            <div className="space-y-1">
              <CardTitle className="flex items-center gap-2">
                <CreditCard className="h-5 w-5" />
                {t('currentPlan.title')}
              </CardTitle>
              <CardDescription>{t('currentPlan.description')}</CardDescription>
            </div>
            {billingStatus?.can_manage_billing && !isTrialUser && billingStatus?.subscription_status !== 'expired' && (
              <Button
                variant="outline"
                onClick={handleManageBilling}
                disabled={isPortalLoading}
              >
                {isPortalLoading && <Loader2 className="mr-2 h-4 w-4 animate-spin" />}
                {t('manageBilling')}
              </Button>
            )}
          </div>
        </CardHeader>
        <CardContent className="space-y-6">
          {walletsExceeded && (
            <div className="bg-orange-50 border border-orange-200 rounded-lg p-4">
              <div className="flex items-center gap-2 mb-2">
                <AlertTriangle className="h-5 w-5 text-orange-600" />
                <div className="font-medium text-orange-700">{t('alerts.limitExceeded.title')}</div>
              </div>
              <div className="text-sm text-orange-600 mb-3">
                {t('alerts.limitExceeded.description', { walletCount, tierName: tBilling(`plans.${currentTier.toLowerCase()}.name`), maxWallets })}
              </div>
              <Button
                onClick={() => setShowUpgradeModal(true)}
                size="sm"
                className="bg-orange-600 hover:bg-orange-700 text-white"
              >
                {t('alerts.limitExceeded.upgrade')}
              </Button>
            </div>
          )}

          {/* Pending Status - Trial Not Started */}
          {billingStatus?.subscription_status === 'pending' && (
            <div className="bg-gradient-to-r from-blue-50 to-indigo-50 border border-blue-200 rounded-lg p-4">
              <div className="flex items-center gap-2 mb-2">
                <Clock className="h-5 w-5 text-blue-600" />
                <div className="font-medium text-blue-700">{t('alerts.pending.title')}</div>
              </div>
              <div className="text-sm text-blue-600 mb-3">
                {t('alerts.pending.description')}
              </div>
              <Button
                onClick={() => window.location.href = '/wallets'}
                size="sm"
                className="bg-blue-600 hover:bg-blue-700 text-white"
              >
                {t('alerts.pending.addWallet')}
              </Button>
            </div>
          )}

          {/* Cancelled Status - Access Until Period End */}
          {billingStatus?.subscription_status === 'canceled' && subscriptionDaysRemaining > 0 && (
            <div className="bg-yellow-50 border border-yellow-200 rounded-lg p-4">
              <div className="flex items-center gap-2 mb-2">
                <AlertTriangle className="h-5 w-5 text-yellow-600" />
                <div className="font-medium text-yellow-700">{t('alerts.cancelled.title')}</div>
              </div>
              <div className="text-sm text-yellow-600 mb-3">
                {t('alerts.cancelled.description', { date: new Date(billingStatus?.subscription_ends_at || '').toLocaleDateString(formatLocale), daysRemaining: subscriptionDaysRemaining })}
              </div>
              <Button
                onClick={handleManageBilling}
                disabled={isPortalLoading}
                size="sm"
                className="bg-yellow-600 hover:bg-yellow-700 text-white"
              >
                {isPortalLoading && <Loader2 className="mr-2 h-4 w-4 animate-spin" />}
                {t('alerts.cancelled.reactivate')}
              </Button>
            </div>
          )}

          {/* Expired Status - Subscription Ended */}
          {billingStatus?.subscription_status === 'expired' && (
            <div className="bg-red-50 border border-red-200 rounded-lg p-4">
              <div className="flex items-center gap-2 mb-2">
                <XCircle className="h-5 w-5 text-red-600" />
                <div className="font-medium text-red-700">{t('alerts.expired.title')}</div>
              </div>
              <div className="text-sm text-red-600 mb-3">
                {t('alerts.expired.description')}
              </div>
              <Button
                onClick={handleManageBilling}
                disabled={isPortalLoading}
                size="sm"
                className="bg-red-600 hover:bg-red-700 text-white"
              >
                {isPortalLoading && <Loader2 className="mr-2 h-4 w-4 animate-spin" />}
                {t('alerts.expired.reactivate')}
              </Button>
            </div>
          )}

          {/* Past Due Status - Payment Failed */}
          {billingStatus?.subscription_status === 'past_due' && (
            <div className="bg-orange-50 border border-orange-200 rounded-lg p-4">
              <div className="flex items-center gap-2 mb-2">
                <AlertTriangle className="h-5 w-5 text-orange-600" />
                <div className="font-medium text-orange-700">{t('alerts.pastDue.title')}</div>
              </div>
              <div className="text-sm text-orange-600 mb-3">
                {t('alerts.pastDue.description')}
              </div>
              <Button
                onClick={handleManageBilling}
                disabled={isPortalLoading}
                size="sm"
                className="bg-orange-600 hover:bg-orange-700 text-white"
              >
                {isPortalLoading && <Loader2 className="mr-2 h-4 w-4 animate-spin" />}
                {t('alerts.pastDue.updatePayment')}
              </Button>
            </div>
          )}

          <div className="flex items-center justify-between">
            <div className="flex items-center gap-4">
              <Badge variant="secondary" className="text-lg px-3 py-1">
                {tBilling(`plans.${currentTier.toLowerCase()}.name`)}
              </Badge>
              {isTrialUser && (
                <div className="flex items-center gap-2">
                  <Badge variant="outline" className="text-orange-600 border-orange-600">
                    {t('badges.trialDaysLeft', { days: trialDaysRemaining })}
                  </Badge>
                </div>
              )}
              {isCancelledUser && subscriptionDaysRemaining > 0 && (
                <div className="flex items-center gap-2">
                  <Badge variant="outline" className="text-yellow-600 border-yellow-600">
                    {t('badges.accessDaysLeft', { days: subscriptionDaysRemaining })}
                  </Badge>
                </div>
              )}
              {!isTrialUser && !isCancelledUser && (
                <span className="text-muted-foreground">{tBilling(`plans.${currentTier.toLowerCase()}.description`)}</span>
              )}
            </div>
            {isTrialUser && (
              <Button onClick={() => setShowUpgradeModal(true)} className="bg-blue-600 hover:bg-blue-700">
                <Zap className="mr-2 h-4 w-4" />
                {t('buttons.subscribe')}
              </Button>
            )}
            {isCancelledUser && subscriptionDaysRemaining > 0 && (
              <Button onClick={handleManageBilling} disabled={isPortalLoading} className="bg-yellow-600 hover:bg-yellow-700">
                {isPortalLoading && <Loader2 className="mr-2 h-4 w-4 animate-spin" />}
                {t('buttons.reactivate')}
              </Button>
            )}
          </div>

          {limits && (
            <div className="grid grid-cols-1 md:grid-cols-4 gap-4">
              <div className={`flex items-center gap-3 p-3 rounded-lg ${
                walletsExceeded ? 'bg-orange-50 border border-orange-200' : 'bg-muted/50'
              }`}>
                <div className="flex items-center gap-2">
                  <Users className={`h-5 w-5 ${walletsExceeded ? 'text-orange-600' : 'text-muted-foreground'}`} />
                  {walletsExceeded && <AlertTriangle className="h-4 w-4 text-orange-600" />}
                </div>
                <div>
                  <div className={`font-medium ${walletsExceeded ? 'text-orange-700' : ''}`}>{t('usage.wallets')}</div>
                  <div className={`text-sm ${walletsExceeded ? 'text-orange-600 font-medium' : 'text-muted-foreground'}`}>
                    {walletCount} / {limits.max_wallets === -1 ? '∞' : limits.max_wallets}
                    {walletsExceeded && <span className="ml-1 text-xs">{t('usage.overLimit')}</span>}
                  </div>
                  {walletsExceeded && (
                    <div className="text-xs text-orange-600 mt-1">
                      {t('usage.walletsInactive')}
                    </div>
                  )}
                </div>
              </div>

              <div className={`flex items-center gap-3 p-3 rounded-lg ${
                contactsExceeded ? 'bg-orange-50 border border-orange-200' : 'bg-muted/50'
              }`}>
                <div className="flex items-center gap-2">
                  <UserCheck className={`h-5 w-5 ${contactsExceeded ? 'text-orange-600' : 'text-muted-foreground'}`} />
                  {contactsExceeded && <AlertTriangle className="h-4 w-4 text-orange-600" />}
                </div>
                <div>
                  <div className={`font-medium ${contactsExceeded ? 'text-orange-700' : ''}`}>{t('usage.contacts')}</div>
                  <div className={`text-sm ${contactsExceeded ? 'text-orange-600 font-medium' : 'text-muted-foreground'}`}>
                    {t('usage.totalContactsAcrossWallets', { count: contactCount })}
                    {contactsExceeded && <span className="ml-1 text-xs">{t('usage.overLimit')}</span>}
                  </div>
                  {maxContactsPerWallet !== null && (
                    <div className={`text-xs mt-1 ${contactsExceeded ? 'text-orange-600' : 'text-muted-foreground'}`}>
                      {t('usage.contactLimitPerWallet', { limit: maxContactsPerWallet === -1 ? '∞' : maxContactsPerWallet })}
                    </div>
                  )}
                </div>
              </div>

              <div className="flex items-center gap-3 p-3 rounded-lg bg-muted/50">
                <TrendingUp className="h-5 w-5 text-muted-foreground" />
                <div>
                  <div className="font-medium">{t('usage.syncInterval')}</div>
                  <div className="text-sm text-muted-foreground">
                    {limits.sync_interval_seconds < 60
                      ? `${limits.sync_interval_seconds}s`
                      : `${Math.round(limits.sync_interval_seconds / 60)}min`}
                  </div>
                </div>
              </div>

              <div className="flex items-center gap-3 p-3 rounded-lg bg-muted/50">
                <Calendar className="h-5 w-5 text-muted-foreground" />
                <div>
                  <div className="font-medium">{t('usage.features')}</div>
                  <div className="text-sm text-muted-foreground">
                    {t('usage.featuresList')}
                  </div>
                </div>
              </div>
            </div>
          )}
        </CardContent>
      </Card>

      {/* Plans Modal */}
      <PlansModal
        isOpen={showUpgradeModal}
        onClose={() => setShowUpgradeModal(false)}
        currentTier={currentTier}
        currentWalletCount={walletCount}
        currentContactCount={contactCount}
        limitType="wallets"
        isTrialUser={isTrialUser}
        billingStatus={billingStatus ? {
          subscription_status: billingStatus.subscription_status,
          can_manage_billing: billingStatus.can_manage_billing,
          stripe_customer_id: billingStatus.stripe_customer_id
        } : undefined}
      />
    </div>
  )
}
