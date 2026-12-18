"use client"

import { Check, Loader2, MoreHorizontal, Pencil, Send, Trash2 } from "lucide-react"
import { useEffect, useRef, useState } from "react"
import { useTranslations } from "next-intl"

import { DeleteContactModal } from "@/components/delete-contact-modal"
import { Badge } from "@/components/ui/badge"
import { Button } from "@/components/ui/button"
import { Card, CardContent, CardHeader } from "@/components/ui/card"
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuSeparator,
  DropdownMenuTrigger,
} from "@/components/ui/dropdown-menu"
import { api } from "@/lib/api"
import { satsToBtc } from "@/lib/utils"
import type { BalanceAlert, Contact, NotificationMethod } from "@/types"
import { PROVIDERS, ProviderIcon } from "./delivery-controls"
import { contactToDraft, getAlertSummary, getContentPreset, redactDeliveryTarget } from "./utils"

function balanceSummary(alerts: BalanceAlert[], t: ReturnType<typeof useTranslations<"walletNotifications">>) {
  if (alerts.length === 0) return t("summary.balance.none")
  if (alerts.length > 1) return t("summary.balance.count", { count: alerts.length })
  const alert = alerts[0]
  const amount = alert.threshold_currency && alert.threshold_fiat_amount
    ? `${alert.threshold_fiat_amount} ${alert.threshold_currency}`
    : `${satsToBtc(alert.threshold_sats)} BTC`
  return t("summary.balance.one", { condition: t(`alertTypes.${alert.alert_type}`), amount })
}

export function ContactSummaryCard({
  contact,
  alerts,
  isSelfHostedMode,
  isReadOnly,
  hasTimelocks = false,
  hasTimelockSpendAlerts = false,
  onEdit,
  onDeleted,
}: {
  contact: Contact
  alerts: BalanceAlert[]
  isSelfHostedMode: boolean
  isReadOnly: boolean
  hasTimelocks?: boolean
  hasTimelockSpendAlerts?: boolean
  onEdit: () => void
  onDeleted: () => void
}) {
  const t = useTranslations("walletNotifications")
  const [deleteOpen, setDeleteOpen] = useState(false)
  const [testingProvider, setTestingProvider] = useState<string | null>(null)
  const [testSucceeded, setTestSucceeded] = useState(false)
  const [testError, setTestError] = useState<string | null>(null)
  const successTimer = useRef<ReturnType<typeof setTimeout> | null>(null)
  useEffect(() => () => {
    if (successTimer.current) clearTimeout(successTimer.current)
  }, [])
  const draft = contactToDraft(contact)
  const enabledMethods = draft.methods.filter((method) => method.is_enabled)
  const testableMethods = isSelfHostedMode
    ? contact.notification_methods.filter((method) => method.is_enabled && ["ntfy", "nostr", "webhook", "telegram"].includes(method.provider_type))
    : []

  const sendTest = async (method: NotificationMethod) => {
    if (successTimer.current) clearTimeout(successTimer.current)
    setTestingProvider(method.provider_type)
    setTestSucceeded(false)
    setTestError(null)
    const saved = {
      walletChecksum: contact.wallet_checksum,
      contactId: contact.id,
      methodId: method.id,
    }
    const destination = method.provider_type === "nostr"
      ? method.display_target ?? method.notification_target
      : method.notification_target
    try {
      const response = method.provider_type === "ntfy"
        ? await api.sendTestNtfyNotification(destination, saved)
        : method.provider_type === "nostr"
          ? await api.sendTestNostrNotification(destination, undefined, saved)
          : method.provider_type === "telegram"
            ? await api.sendTestTelegramNotification(destination, saved)
            : await api.sendTestWebhookNotification(destination, saved)
      if (response.success) {
        setTestSucceeded(true)
        successTimer.current = setTimeout(() => setTestSucceeded(false), 3000)
      } else {
        setTestError(response.error || t("delivery.testFailed"))
      }
    } catch (caught) {
      setTestError(caught instanceof Error ? caught.message : t("delivery.testFailed"))
    } finally {
      setTestingProvider(null)
    }
  }

  return (
    <Card>
      <CardHeader className="pb-3">
        <div className="flex items-start justify-between gap-4">
          <div className="min-w-0 space-y-1">
            <div className="flex flex-wrap items-center gap-2">
              <h2 className="truncate text-base font-semibold">{contact.name}</h2>
              <Badge variant={contact.is_active && enabledMethods.length > 0 ? "secondary" : "outline"}>
                {contact.is_active && enabledMethods.length > 0 ? t("summary.active") : t("summary.inactive")}
              </Badge>
            </div>
            <p className="text-xs text-muted-foreground">{t("summary.deliveryNotice")}</p>
          </div>
          {!isReadOnly && (
            <div className="flex items-center gap-1">
              <Button type="button" variant="outline" size="sm" onClick={onEdit}>
                <Pencil className="h-4 w-4" aria-hidden="true" />
                {t("contactActions.edit")}
              </Button>
              <DropdownMenu>
                <DropdownMenuTrigger asChild>
                  <Button type="button" variant="ghost" size="icon" aria-label={t("actions.contactMenu")}>
                    <MoreHorizontal className="h-4 w-4" aria-hidden="true" />
                  </Button>
                </DropdownMenuTrigger>
                <DropdownMenuContent align="end">
                  <DropdownMenuItem onClick={onEdit}>
                    <Pencil className="mr-2 h-4 w-4" aria-hidden="true" />
                    {t("contactActions.edit")}
                  </DropdownMenuItem>
                  <DropdownMenuSeparator />
                  <DropdownMenuItem className="text-destructive focus:text-destructive" onClick={() => setDeleteOpen(true)}>
                    <Trash2 className="mr-2 h-4 w-4" aria-hidden="true" />
                    {t("contactActions.delete")}
                  </DropdownMenuItem>
                </DropdownMenuContent>
              </DropdownMenu>
            </div>
          )}
        </div>
      </CardHeader>
      <CardContent className="space-y-4">
        <dl className="grid gap-4 text-sm md:grid-cols-2">
          <SummaryItem label={t("summary.delivery")}>
            {draft.methods.length === 0 ? (
              <span>{t("delivery.noMethods")}</span>
            ) : (
              <span className="space-y-1">
                {draft.methods.map((method) => {
                  const provider = PROVIDERS.find((item) => item.value === method.provider_type) ?? PROVIDERS[0]
                  return (
                    <span key={method.provider_type} className="flex items-center gap-2">
                      <ProviderIcon provider={provider} />
                      <span className="break-all">{provider.label}: {redactDeliveryTarget(method)}</span>
                      {!method.is_enabled && <Badge variant="outline">{t("summary.disabled")}</Badge>}
                    </span>
                  )
                })}
              </span>
            )}
          </SummaryItem>
          <SummaryItem label={t("summary.transactionAlerts")}>
            {t(`summary.alerts.${getAlertSummary(draft)}`)}
          </SummaryItem>
          <SummaryItem label={t("summary.messageContent")}>
            <span className="space-y-1">
              {draft.methods.map((method) => {
                const provider = PROVIDERS.find((item) => item.value === method.provider_type)
                return (
                  <span key={method.provider_type} className="block">
                    {provider?.label ?? method.provider_type}: {t(`privacy.presets.${getContentPreset(method.content_fields)}.label`)}
                  </span>
                )
              })}
            </span>
          </SummaryItem>
          <SummaryItem label={t("summary.balanceAlerts")}>
            {balanceSummary(alerts, t)}
          </SummaryItem>
          {hasTimelocks && (
            <SummaryItem label={t("summary.timelockReminders")}>
              {t(draft.notify_timelock_reminders ? "summary.timelock.on" : "summary.timelock.off")}
            </SummaryItem>
          )}
          {hasTimelockSpendAlerts && (
            <SummaryItem label={t("summary.timelockSpends")}>
              {t(draft.notify_timelock_spends ? "summary.timelockSpendsOn" : "summary.timelockSpendsOff")}
            </SummaryItem>
          )}
        </dl>

        {testableMethods.length > 0 && !isReadOnly && (
          <div className="space-y-2 border-t pt-3">
            {testableMethods.length === 1 ? (
              <Button type="button" variant="outline" size="sm" onClick={() => sendTest(testableMethods[0])} disabled={Boolean(testingProvider)}>
                {testingProvider
                  ? <Loader2 className="h-4 w-4 animate-spin" aria-hidden="true" />
                  : testSucceeded
                    ? <Check className="h-4 w-4 text-green-600" aria-hidden="true" />
                    : <Send className="h-4 w-4" aria-hidden="true" />}
                <span aria-live="polite">
                  {testingProvider ? t("delivery.testing") : testSucceeded ? t("delivery.testSent") : t("delivery.sendTest")}
                </span>
              </Button>
            ) : (
              <DropdownMenu>
                <DropdownMenuTrigger asChild>
                  <Button type="button" variant="outline" size="sm" disabled={Boolean(testingProvider)}>
                    {testingProvider
                      ? <Loader2 className="h-4 w-4 animate-spin" aria-hidden="true" />
                      : testSucceeded
                        ? <Check className="h-4 w-4 text-green-600" aria-hidden="true" />
                        : <Send className="h-4 w-4" aria-hidden="true" />}
                    <span aria-live="polite">
                      {testingProvider ? t("delivery.testing") : testSucceeded ? t("delivery.testSent") : t("delivery.sendTest")}
                    </span>
                  </Button>
                </DropdownMenuTrigger>
                <DropdownMenuContent>
                  {testableMethods.map((method) => {
                    const provider = PROVIDERS.find((item) => item.value === method.provider_type) ?? PROVIDERS[0]
                    return (
                      <DropdownMenuItem key={method.id} onClick={() => sendTest(method)}>
                        <ProviderIcon provider={provider} />
                        {provider.label}
                      </DropdownMenuItem>
                    )
                  })}
                </DropdownMenuContent>
              </DropdownMenu>
            )}
            {testError && <p role="alert" className="text-sm text-destructive">{testError}</p>}
            <p className="text-xs text-muted-foreground">{t("summary.testHint")}</p>
          </div>
        )}
      </CardContent>

      <DeleteContactModal
        contact={contact}
        isOpen={deleteOpen}
        onClose={() => setDeleteOpen(false)}
        onConfirmDelete={async () => {
          await api.deleteContact(contact.wallet_checksum, contact.id)
          onDeleted()
        }}
      />
    </Card>
  )
}

function SummaryItem({ label, children }: { label: string; children: React.ReactNode }) {
  return (
    <div className="space-y-1">
      <dt className="text-xs font-medium text-muted-foreground">{label}</dt>
      <dd>{children}</dd>
    </div>
  )
}
