"use client"

import { Fragment } from "react"
import { Hourglass } from "lucide-react"
import { useTranslations } from "next-intl"

import { Badge } from "@/components/ui/badge"
import { useTimelockLabel } from "@/components/wallet-detail/spending-paths-card"
import type { TimelockSpend } from "@/types"

/** Marks a transaction that spent the wallet's coins through a timelocked path. */
export function TimelockSpendBadge() {
  const t = useTranslations("transactions")

  return (
    <Badge
      variant="outline"
      className="border-orange-200 text-orange-800 dark:border-orange-900/60 dark:text-orange-200"
      title={t("tooltips.timelockSpend")}
    >
      <Hourglass aria-hidden="true" />
      {t("timelockSpend.badge")}
    </Badge>
  )
}

/**
 * The timelocked spending paths a transaction used: the timelock each one
 * waited for and the keys it needs, as the wallet's spending paths list them.
 *
 * A path without timelocks stands for a spend the server could not read,
 * which it reports as a timelocked spend to be safe.
 */
export function TimelockSpendDetails({ timelockSpend }: { timelockSpend: TimelockSpend }) {
  const t = useTranslations("transactions")
  const timelockLabel = useTimelockLabel()
  const someRead = timelockSpend.paths.some((path) => path.timelocks.length > 0)
  const someUnread = timelockSpend.paths.some((path) => path.timelocks.length === 0)

  return (
    <div className="flex items-start gap-3 text-sm">
      <span className="min-w-[80px] shrink-0 font-medium">{t("timelockSpend.heading")}:</span>
      <div className="min-w-0 space-y-1">
        <ul className="space-y-1">
          {timelockSpend.paths.map((path, index) => (
            <li key={path.path_id ?? index} className="flex flex-wrap items-center gap-1.5">
              {path.timelocks.map((timelock, position) => (
                <Fragment key={timelock.kind}>
                  {position > 0 && <span className="text-xs text-muted-foreground">+</span>}
                  <Badge variant="secondary" className="h-auto whitespace-normal text-left">
                    {timelockLabel(timelock)}
                  </Badge>
                </Fragment>
              ))}
              {path.signers ? (
                <span className="text-xs text-muted-foreground">
                  {t("timelockSpend.keys")}:{" "}
                  <span className="break-words font-mono text-foreground">{path.signers}</span>
                </span>
              ) : (
                <span className="text-xs text-muted-foreground">{t("timelockSpend.unlisted")}</span>
              )}
            </li>
          ))}
        </ul>
        {someRead && (
          <p className="text-xs text-muted-foreground">{t("timelockSpend.description")}</p>
        )}
        {someUnread && (
          <p className="text-xs text-muted-foreground">{t("timelockSpend.unreadable")}</p>
        )}
      </div>
    </div>
  )
}
