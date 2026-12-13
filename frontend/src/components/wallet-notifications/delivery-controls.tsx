"use client"

import Image from "next/image"
import { Bell, Check, Loader2, RadioTower, Send, Webhook as WebhookIcon } from "lucide-react"
import { useEffect, useMemo, useRef, useState } from "react"
import { useTranslations } from "next-intl"

import {
  NostrProviderFields,
  NtfyProviderFields,
  TelegramProviderFields,
  WebhookProviderFields,
  validateTelegramChatId,
  validateWebhookUrl,
} from "@/components/contact-modal/index"
import { Button } from "@/components/ui/button"
import { Input } from "@/components/ui/input"
import { Label } from "@/components/ui/label"
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select"
import { useNtfyServerTarget } from "@/hooks/useNtfyServerUrl"
import { api } from "@/lib/api"
import { cn } from "@/lib/utils"
import type { MethodDraft, NotificationProvider } from "./types"
import { generatePrivateNtfyTopic } from "./utils"

export const PROVIDERS = [
  { value: "ntfy", label: "ntfy", icon: Bell, imageSrc: "/images/notifications/ntfy-bw.svg", invertInDarkMode: true },
  { value: "nostr", label: "Nostr", icon: RadioTower, imageSrc: "/images/notifications/nostr-bw.svg", invertInDarkMode: true },
  { value: "webhook", label: "Webhook", icon: WebhookIcon },
  { value: "telegram", label: "Telegram", icon: Send },
] as const

export function ProviderIcon({ provider }: { provider: (typeof PROVIDERS)[number] }) {
  if ("imageSrc" in provider) {
    return (
      <Image
        src={provider.imageSrc}
        alt=""
        aria-hidden="true"
        width={16}
        height={16}
        className={cn("h-4 w-4 shrink-0", provider.invertInDarkMode && "dark:invert")}
      />
    )
  }
  const Icon = provider.icon
  return <Icon className="h-4 w-4" aria-hidden="true" />
}

export function availableProviders(registeredProviderNames: string[]) {
  return PROVIDERS.filter((provider) =>
    provider.value === "ntfy" || registeredProviderNames.includes(provider.value)
  )
}

export function DeliveryTargetFields({
  method,
  onChange,
  disabled = false,
}: {
  method: MethodDraft
  onChange: (method: MethodDraft) => void
  disabled?: boolean
}) {
  const ntfyServerTarget = useNtfyServerTarget()

  if (method.provider_type === "ntfy") {
    return (
      <NtfyProviderFields
        topic={method.notification_target}
        onTopicChange={(notification_target) => onChange({ ...method, notification_target })}
        defaultTopicPlaceholder={ntfyServerTarget.defaultTopic || generatePrivateNtfyTopic()}
        disabled={disabled}
        ntfyServerUrl={ntfyServerTarget.url}
        ntfyServerIsBrowserSafe={ntfyServerTarget.isBrowserSafe}
        managedDefaultTopic={ntfyServerTarget.defaultTopic}
        containerClassName="space-y-2"
      />
    )
  }
  if (method.provider_type === "nostr") {
    return (
      <NostrProviderFields
        recipient={method.notification_target}
        onRecipientChange={(notification_target) => onChange({ ...method, notification_target })}
        disabled={disabled}
      />
    )
  }
  if (method.provider_type === "webhook") {
    return (
      <WebhookProviderFields
        url={method.notification_target}
        onUrlChange={(notification_target) => onChange({ ...method, notification_target })}
        disabled={disabled}
        showTest={false}
      />
    )
  }
  return (
    <TelegramProviderFields
      chatId={method.notification_target}
      onChatIdChange={(notification_target) => onChange({ ...method, notification_target })}
      disabled={disabled}
      showTest={false}
    />
  )
}

export function DeliveryStepFields({
  name,
  onNameChange,
  method,
  onMethodChange,
  registeredProviderNames,
  ntfyTopicWasEdited,
  onNtfyTopicWasEditedChange,
  onDirty,
  disabled = false,
}: {
  name: string
  onNameChange: (name: string) => void
  method: MethodDraft
  onMethodChange: (method: MethodDraft) => void
  registeredProviderNames: string[]
  ntfyTopicWasEdited: boolean
  onNtfyTopicWasEditedChange: (edited: boolean) => void
  onDirty?: () => void
  disabled?: boolean
}) {
  const t = useTranslations("walletNotifications")
  const ntfyServerTarget = useNtfyServerTarget()
  const providers = useMemo(
    () => availableProviders(registeredProviderNames),
    [registeredProviderNames]
  )
  useEffect(() => {
    if (
      method.provider_type === "ntfy" &&
      ntfyServerTarget.defaultTopic &&
      method.notification_target !== ntfyServerTarget.defaultTopic &&
      !ntfyTopicWasEdited
    ) {
      onMethodChange({ ...method, notification_target: ntfyServerTarget.defaultTopic })
    }
  }, [method, ntfyServerTarget.defaultTopic, ntfyTopicWasEdited, onMethodChange])

  const setProvider = (provider_type: NotificationProvider) => {
    onDirty?.()
    const nextTarget = provider_type === "ntfy"
      ? ntfyServerTarget.defaultTopic || generatePrivateNtfyTopic()
      : ""
    onNtfyTopicWasEditedChange(false)
    onMethodChange({ ...method, provider_type, notification_target: nextTarget })
  }

  return (
    <div className="space-y-5">
      <div className="space-y-2">
        <Label htmlFor="notification-destination-name">{t("delivery.name")}</Label>
        <Input
          id="notification-destination-name"
          value={name}
          onChange={(event) => onNameChange(event.target.value)}
          placeholder={t("editor.namePlaceholder")}
          disabled={disabled}
        />
        <p className="text-xs text-muted-foreground">{t("delivery.nameHint")}</p>
      </div>
      <div className="space-y-2">
        <Label>{t("delivery.method")}</Label>
        <Select value={method.provider_type} onValueChange={(value) => setProvider(value as NotificationProvider)} disabled={disabled}>
          <SelectTrigger aria-label={t("delivery.method")}>
            <SelectValue />
          </SelectTrigger>
          <SelectContent>
            {providers.map((provider) => (
              <SelectItem key={provider.value} value={provider.value}>
                <span className="flex items-center gap-2">
                  <ProviderIcon provider={provider} />
                  {provider.label}
                </span>
              </SelectItem>
            ))}
          </SelectContent>
        </Select>
      </div>
      <DeliveryTargetFields
        method={method}
        onChange={(next) => {
          onDirty?.()
          if (next.provider_type === "ntfy" && next.notification_target !== method.notification_target) {
            onNtfyTopicWasEditedChange(true)
          }
          onMethodChange(next)
        }}
        disabled={disabled}
      />
      <TestDeliveryButton method={method} disabled={disabled} />
    </div>
  )
}

export function TestDeliveryButton({ method, disabled = false }: { method: MethodDraft; disabled?: boolean }) {
  const t = useTranslations("walletNotifications")
  const [testing, setTesting] = useState(false)
  const [testSucceeded, setTestSucceeded] = useState(false)
  const [error, setError] = useState<string | null>(null)
  const successTimer = useRef<ReturnType<typeof setTimeout> | null>(null)
  const requestVersion = useRef(0)
  const destinationKey = `${method.provider_type}:${method.notification_target.trim()}`
  const latestDestinationKey = useRef(destinationKey)
  useEffect(() => {
    latestDestinationKey.current = destinationKey
    requestVersion.current += 1
    if (successTimer.current) clearTimeout(successTimer.current)
    setTesting(false)
    setTestSucceeded(false)
    setError(null)
  }, [destinationKey])
  useEffect(() => () => {
    if (successTimer.current) clearTimeout(successTimer.current)
  }, [])

  const test = async () => {
    if (successTimer.current) clearTimeout(successTimer.current)
    const testedDestinationKey = destinationKey
    const requestId = ++requestVersion.current
    const providerType = method.provider_type
    const notificationTarget = method.notification_target.trim()
    setTesting(true)
    setTestSucceeded(false)
    setError(null)
    try {
      const response = providerType === "ntfy"
        ? await api.sendTestNtfyNotification(notificationTarget)
        : providerType === "nostr"
          ? await api.sendTestNostrNotification(notificationTarget)
          : providerType === "telegram"
            ? await api.sendTestTelegramNotification(notificationTarget)
            : await api.sendTestWebhookNotification(notificationTarget)
      if (requestId !== requestVersion.current || testedDestinationKey !== latestDestinationKey.current) return
      if (response.success) {
        setTestSucceeded(true)
        successTimer.current = setTimeout(() => setTestSucceeded(false), 3000)
      } else {
        setError(response.error || t("delivery.testFailed"))
      }
    } catch (caught) {
      if (requestId !== requestVersion.current || testedDestinationKey !== latestDestinationKey.current) return
      setError(caught instanceof Error ? caught.message : t("delivery.testFailed"))
    } finally {
      if (requestId === requestVersion.current && testedDestinationKey === latestDestinationKey.current) {
        setTesting(false)
      }
    }
  }

  const valid = Boolean(method.notification_target.trim()) &&
    (method.provider_type !== "webhook" || validateWebhookUrl(method.notification_target)) &&
    (method.provider_type !== "telegram" || validateTelegramChatId(method.notification_target))

  return (
    <div className="space-y-2">
      <Button type="button" variant="outline" size="sm" onClick={test} disabled={disabled || testing || !valid}>
        {testing
          ? <Loader2 className="h-4 w-4 animate-spin" aria-hidden="true" />
          : testSucceeded
            ? <Check className="h-4 w-4 text-green-600" aria-hidden="true" />
            : <Send className="h-4 w-4" aria-hidden="true" />}
        <span aria-live="polite">
          {testing ? t("delivery.testing") : testSucceeded ? t("delivery.testSent") : t("delivery.sendTest")}
        </span>
      </Button>
      {error && <p role="alert" className="text-sm text-destructive">{error}</p>}
      <p className="text-xs text-muted-foreground">{t("delivery.connectivityHint")}</p>
    </div>
  )
}
