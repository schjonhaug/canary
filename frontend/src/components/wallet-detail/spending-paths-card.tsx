"use client"

import Link from "next/link"
import { AlertTriangle } from "lucide-react"
import { Fragment, useEffect, useId, useRef, useState } from "react"
import { useLocale, useTranslations } from "next-intl"

import { Alert, AlertDescription, AlertTitle } from "@/components/ui/alert"
import { Badge } from "@/components/ui/badge"
import { Button } from "@/components/ui/button"
import { Card, CardContent } from "@/components/ui/card"
import { Input } from "@/components/ui/input"
import { Label } from "@/components/ui/label"
import { Switch } from "@/components/ui/switch"
import { useFormatters } from "@/hooks/useFormatters"
import { api, ApiError } from "@/lib/api"
import { getTranslatedApiError } from "@/lib/utils"
import { formatRelativeTime } from "@/lib/wallet-time"
import type {
  SpendingPath,
  SpendingPathsResponse,
  Timelock,
  TimelockReminderSettings,
} from "@/types"

const SECONDS_PER_BLOCK = 600
const SECONDS_PER_RELATIVE_TIME_UNIT = 512
const MAX_LEAD_DAYS = 365
const MAX_LEAD_TIMES = 5

type DurationUnit = "hours" | "days" | "months" | "years"

/** Rounds a duration to the unit a person would use for it. */
export function approximateDuration(seconds: number): { unit: DurationUnit; count: number } {
  const hours = seconds / 3600
  if (hours < 48) return { unit: "hours", count: Math.max(1, Math.round(hours)) }
  const days = seconds / 86400
  if (days < 60) return { unit: "days", count: Math.round(days) }
  if (days < 730) return { unit: "months", count: Math.round(days / 30.44) }
  return { unit: "years", count: Math.round(days / 365.25) }
}

/**
 * Parses "30, 7" into reminder lead times, largest first, as the server
 * stores them. Returns `null` when a value is not a whole number of days from
 * 1 to 365 or there are more than five values. An empty field is valid: only
 * the opening is announced.
 */
export function parseLeadDays(text: string): number[] | null {
  const values: number[] = []
  for (const part of text.split(/[\s,;]+/).filter(Boolean)) {
    if (!/^\d+$/.test(part)) return null
    const days = Number(part)
    if (days < 1 || days > MAX_LEAD_DAYS) return null
    if (!values.includes(days)) values.push(days)
  }
  if (values.length > MAX_LEAD_TIMES) return null
  return values.sort((a, b) => b - a)
}

/**
 * Words a timelock the way the spending paths list does, for example
 * "After about 6 months (26,280 blocks)".
 */
export function useTimelockLabel(): (timelock: Timelock) => string {
  const t = useTranslations("wallets.spendingPaths")
  const { formatNumber, locale } = useFormatters()
  const duration = (seconds: number) => {
    const { unit, count } = approximateDuration(seconds)
    return t(`duration.${unit}`, { count })
  }

  return (timelock) => {
    switch (timelock.kind) {
      case "relative_blocks":
        return t("afterBlocks", {
          blocks: formatNumber(timelock.blocks),
          duration: duration(timelock.blocks * SECONDS_PER_BLOCK),
        })
      case "relative_time":
        return t("afterTime", { duration: duration(timelock.units * SECONDS_PER_RELATIVE_TIME_UNIT) })
      case "absolute_height":
        return t("fromBlock", { height: formatNumber(timelock.height) })
      case "absolute_time":
        return t("fromDate", { date: formatMediumDate(timelock.unix_time, locale) })
    }
  }
}

function formatMediumDate(unix: number, locale: string): string {
  return new Intl.DateTimeFormat(locale, { dateStyle: "medium" }).format(new Date(unix * 1000))
}

function isRelative(timelock: Timelock): boolean {
  return timelock.kind === "relative_blocks" || timelock.kind === "relative_time"
}

type LoadState =
  | { kind: "loading" }
  | { kind: "error"; error: unknown }
  | { kind: "ready"; data: SpendingPathsResponse }

/**
 * Lists the spending paths of a wallet with a timelocked path, when each one
 * opens for the wallet's coins, and the wallet's timelock reminder settings.
 * Renders nothing for wallets without a timelocked path.
 */
export function SpendingPathsCard({
  walletChecksum,
  canEdit,
  refreshKey,
}: {
  walletChecksum: string
  canEdit: boolean
  /** Changes when the wallet syncs, to refresh the coin counts. */
  refreshKey?: string | number | null
}) {
  const t = useTranslations("wallets.spendingPaths")
  const tApiErrors = useTranslations("errors.api")
  const headingId = useId()
  const [state, setState] = useState<LoadState>({ kind: "loading" })
  const [attempt, setAttempt] = useState(0)

  useEffect(() => {
    let active = true
    api.getSpendingPaths(walletChecksum)
      .then((data) => {
        if (active) setState({ kind: "ready", data })
      })
      .catch((error: unknown) => {
        // Keep showing the last good answer when a refresh fails.
        if (active) setState((current) => current.kind === "ready" ? current : { kind: "error", error })
      })
    return () => {
      active = false
    }
  }, [walletChecksum, refreshKey, attempt])

  if (state.kind === "loading") return null
  if (state.kind === "ready" && state.data.status === "none") return null

  const updateReminders = (reminders: TimelockReminderSettings) =>
    setState((current) => current.kind === "ready"
      ? { kind: "ready", data: { ...current.data, reminders } }
      : current)

  return (
    <Card>
      <CardContent>
        <section aria-labelledby={headingId} className="space-y-4">
          <div>
            <h2 id={headingId} className="text-sm font-medium text-muted-foreground">
              {t("title")}
            </h2>
            {state.kind === "ready" && state.data.status === "ok" && (
              <p className="mt-1 text-xs text-muted-foreground">{t("intro")}</p>
            )}
          </div>

          {state.kind === "error" && (
            <div className="space-y-2">
              <p role="alert" className="text-xs text-red-700 dark:text-red-400">
                {state.error instanceof ApiError
                  ? getTranslatedApiError(state.error, tApiErrors)
                  : t("loadFailed")}
              </p>
              <Button type="button" variant="outline" size="sm" onClick={() => {
                setState({ kind: "loading" })
                setAttempt((value) => value + 1)
              }}>
                {t("retry")}
              </Button>
            </div>
          )}

          {state.kind === "ready" && state.data.status === "too_complex" && (
            <p className="text-sm text-muted-foreground">{t("tooComplex")}</p>
          )}

          {state.kind === "ready" && state.data.status === "ok" && (
            <SpendingPathList
              data={state.data}
              walletChecksum={walletChecksum}
              canEdit={canEdit}
              onRemindersSaved={updateReminders}
            />
          )}
        </section>
      </CardContent>
    </Card>
  )
}

function SpendingPathList({
  data,
  walletChecksum,
  canEdit,
  onRemindersSaved,
}: {
  data: SpendingPathsResponse
  walletChecksum: string
  canEdit: boolean
  onRemindersSaved: (reminders: TimelockReminderSettings) => void
}) {
  const t = useTranslations("wallets.spendingPaths")
  const anyOpen = data.paths.some((path) => path.timelocks.length > 0 && path.coins_open > 0)
  const estimatesBlocks = data.paths.some((path) =>
    path.timelocks.some((timelock) => timelock.kind === "relative_blocks" || timelock.kind === "absolute_height")
  )

  return (
    <>
      {anyOpen && (
        <Alert className="border-orange-200 bg-orange-50 dark:border-orange-900/60 dark:bg-orange-950/40 [&>svg]:text-orange-700 dark:[&>svg]:text-orange-300">
          <AlertTriangle className="h-4 w-4" aria-hidden="true" />
          <AlertTitle className="text-orange-800 dark:text-orange-200">{t("openAlert.title")}</AlertTitle>
          <AlertDescription className="text-orange-800 dark:text-orange-200">
            {t("openAlert.description")}
          </AlertDescription>
        </Alert>
      )}

      <ul className="divide-y">
        {data.paths.map((path) => (
          <SpendingPathRow key={path.id} path={path} coinsCounted={data.coins_counted} />
        ))}
      </ul>

      {estimatesBlocks && (
        <p className="text-xs text-muted-foreground">{t("blockEstimate")}</p>
      )}

      <ReminderSettings
        walletChecksum={walletChecksum}
        settings={data.reminders}
        canEdit={canEdit}
        onSaved={onRemindersSaved}
      />
    </>
  )
}

function SpendingPathRow({ path, coinsCounted }: { path: SpendingPath; coinsCounted: boolean }) {
  const t = useTranslations("wallets.spendingPaths")
  const uiLocale = useLocale()
  const { locale } = useFormatters()
  const timelockLabel = useTimelockLabel()
  const formatDate = (unix: number) => formatMediumDate(unix, locale)

  const timelocked = path.timelocks.length > 0
  const relative = path.timelocks.some(isRelative)
  // Without a block height the opening is a fixed time, not an estimate.
  const exactOpening = path.next_opening_height === null
  const opensAt = path.next_opening_unix
  const opening = opensAt === null ? null : {
    date: formatDate(opensAt),
    relative: formatRelativeTime(opensAt, uiLocale),
  }

  return (
    <li className="space-y-2 py-3 first:pt-0 last:pb-0">
      {timelocked ? (
        // A path with two timelocks needs both: "+" joins them, as it joins keys.
        <div className="flex flex-wrap items-center gap-1.5">
          {path.timelocks.map((timelock, index) => (
            <Fragment key={timelock.kind}>
              {index > 0 && <span className="text-xs text-muted-foreground">+</span>}
              <Badge variant="secondary" className="h-auto whitespace-normal text-left">
                {timelockLabel(timelock)}
              </Badge>
            </Fragment>
          ))}
        </div>
      ) : (
        <Badge variant="outline" className="h-auto whitespace-normal text-left">
          {t("anyTime")}
        </Badge>
      )}
      <div>
        <div className="text-xs text-muted-foreground">{t("keysNeeded")}</div>
        <div className="break-words font-mono text-xs">{path.signers}</div>
      </div>

      {timelocked && (
        <div className="space-y-1 text-xs">
          {!coinsCounted ? (
            <p className="text-muted-foreground">{t("status.notCounted")}</p>
          ) : (
            <>
              {path.coins_open > 0 && (
                <p className="flex items-start gap-1.5 font-medium text-orange-700 dark:text-orange-300">
                  <AlertTriangle className="mt-px h-3.5 w-3.5 shrink-0" aria-hidden="true" />
                  <span>
                    {t("status.openNow", { count: path.coins_open })}
                    {relative && <span className="block font-normal">{t("status.restartAdvice", { count: path.coins_open })}</span>}
                  </span>
                </p>
              )}
              {path.coins_waiting > 0 && opening && (
                <p>
                  {!relative
                    ? exactOpening
                      ? t("status.opensOn", opening)
                      : t("status.opensAround", opening)
                    : path.coins_open > 0
                      ? t("status.opensAroundNext", opening)
                      : t("status.opensAroundOldest", opening)}
                </p>
              )}
              {path.coins_open === 0 && path.coins_waiting === 0 && (
                <p className="text-muted-foreground">
                  {path.coins_unconfirmed > 0 ? t("status.noConfirmedCoins") : t("status.noCoins")}
                </p>
              )}
            </>
          )}
          {!path.reminders && (
            <p className="text-muted-foreground">{t("status.notCovered")}</p>
          )}
        </div>
      )}
    </li>
  )
}

function ReminderSettings({
  walletChecksum,
  settings,
  canEdit,
  onSaved,
}: {
  walletChecksum: string
  settings: TimelockReminderSettings
  canEdit: boolean
  onSaved: (settings: TimelockReminderSettings) => void
}) {
  const t = useTranslations("wallets.spendingPaths.reminders")
  const tApiErrors = useTranslations("errors.api")
  const { locale } = useFormatters()
  const switchId = useId()
  const fieldId = useId()
  const helperId = useId()
  const errorId = useId()
  const [editing, setEditing] = useState(false)
  const [input, setInput] = useState("")
  const [inputError, setInputError] = useState<string | null>(null)
  const [saving, setSaving] = useState(false)
  const [saveError, setSaveError] = useState<string | null>(null)
  const [saved, setSaved] = useState(false)
  const fieldRef = useRef<HTMLInputElement>(null)
  const changeTimingRef = useRef<HTMLButtonElement>(null)
  const wasEditing = useRef(false)

  // Move focus into the field when it opens and back to its button when it closes.
  useEffect(() => {
    if (editing) fieldRef.current?.focus()
    else if (wasEditing.current) changeTimingRef.current?.focus()
    wasEditing.current = editing
  }, [editing])

  const save = async (next: TimelockReminderSettings) => {
    setSaving(true)
    setSaveError(null)
    setSaved(false)
    try {
      onSaved(await api.updateTimelockReminders(walletChecksum, next))
      return true
    } catch (caught) {
      setSaveError(caught instanceof ApiError ? getTranslatedApiError(caught, tApiErrors) : t("saveFailed"))
      return false
    } finally {
      setSaving(false)
    }
  }

  const startEditing = () => {
    setInput(settings.lead_days.join(", "))
    setInputError(null)
    setSaved(false)
    setEditing(true)
  }

  const saveTiming = async () => {
    const leadDays = parseLeadDays(input)
    if (!leadDays) {
      setInputError(t("invalid"))
      return
    }
    if (await save({ enabled: settings.enabled, lead_days: leadDays })) {
      setEditing(false)
      setSaved(true)
    }
  }

  const leadList = new Intl.ListFormat(locale, { type: "conjunction" })
    .format(settings.lead_days.map(String))
  const timing = settings.lead_days.length === 0
    ? t("openingOnly")
    : t("timing", { days: leadList, count: settings.lead_days[settings.lead_days.length - 1] })

  return (
    <div className="space-y-3 border-t pt-4">
      <div className="flex items-center justify-between gap-3">
        <Label htmlFor={switchId} className="text-sm font-medium">{t("switch")}</Label>
        <Switch
          id={switchId}
          checked={settings.enabled}
          disabled={!canEdit || saving}
          onCheckedChange={(enabled) => void save({ ...settings, enabled })}
        />
      </div>

      <p className="text-xs text-muted-foreground">
        {settings.enabled ? timing : t("off")}
      </p>

      {settings.enabled && canEdit && !editing && (
        <Button ref={changeTimingRef} type="button" variant="outline" size="sm" onClick={startEditing} disabled={saving}>
          {t("changeTiming")}
        </Button>
      )}

      {editing && (
        <div className="space-y-2">
          <Label htmlFor={fieldId} className="text-xs">{t("field")}</Label>
          <Input
            ref={fieldRef}
            id={fieldId}
            value={input}
            inputMode="numeric"
            autoComplete="off"
            onChange={(event) => {
              setInput(event.target.value)
              setInputError(null)
            }}
            onKeyDown={(event) => {
              if (event.key === "Enter") void saveTiming()
              if (event.key === "Escape") setEditing(false)
            }}
            disabled={saving}
            aria-invalid={inputError ? true : undefined}
            aria-describedby={inputError ? `${helperId} ${errorId}` : helperId}
          />
          <p id={helperId} className="text-xs text-muted-foreground">{t("helper")}</p>
          {inputError && <p id={errorId} role="alert" className="text-xs text-red-700 dark:text-red-400">{inputError}</p>}
          <div className="flex gap-2">
            <Button type="button" size="sm" onClick={() => void saveTiming()} disabled={saving}>
              {saving ? t("saving") : t("save")}
            </Button>
            <Button type="button" variant="ghost" size="sm" onClick={() => setEditing(false)} disabled={saving}>
              {t("cancel")}
            </Button>
          </div>
        </div>
      )}

      {saved && <p role="status" className="text-xs text-green-700 dark:text-green-500">{t("saved")}</p>}
      {saveError && <p role="alert" className="text-xs text-red-700 dark:text-red-400">{saveError}</p>}

      <p className="text-xs text-muted-foreground">
        {t("contacts")}{" "}
        <Link href={`/wallets/${walletChecksum}/notifications`} className="underline underline-offset-2 hover:text-foreground">
          {t("manageContacts")}
        </Link>
      </p>
    </div>
  )
}
