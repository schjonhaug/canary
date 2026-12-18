import React from "react"
import { render, screen, within } from "@testing-library/react"

import { TransactionCard } from "../transaction-card"
import type { TimelockSpend, Transaction } from "@/types"

jest.mock("@/hooks/useTxExplorer", () => ({
  useTxExplorer: () => ({ name: "Mempool", baseUrl: "https://mempool.space" }),
}))

// 1 September 2027 at midday UTC. The app shows it as a date in the viewer's
// time zone, so the expected text is formatted the same way.
const LOCK_TIME = 1_819_756_800 + 12 * 3600
const LOCK_DATE = new Intl.DateTimeFormat("en-US", { dateStyle: "medium" }).format(
  new Date(LOCK_TIME * 1000)
)

const send: Transaction = {
  txid: "c".repeat(64),
  wallet_checksum: "vault123",
  wallet_name: "Vault",
  transaction_type: "send",
  amount_sats: 50_000,
  fee_sats: 300,
  block_height: null,
  first_seen_at: 1_700_000_000,
  confirmed_at: null,
  parent_txid: null,
  transaction_status: "pending",
  replaced_by_txid: null,
  replaced_at: null,
  notification_status: [],
}

const recovery: TimelockSpend = {
  paths: [{
    path_id: "0123abcd4567ef89",
    signers: "0badc0de",
    timelocks: [{ kind: "relative_blocks", blocks: 26_280 }],
  }],
}

function renderCard(timelock_spend: TimelockSpend | null, isExpanded = false) {
  return render(
    <TransactionCard
      transaction={{ ...send, timelock_spend }}
      showWalletName={false}
      isExpanded={isExpanded}
      onToggle={() => undefined}
    />
  )
}

describe("a transaction that spent through a timelocked path", () => {
  it("is marked in the list", () => {
    renderCard(recovery)
    const badge = screen.getByText("Timelocked path")
    expect(badge).toHaveAttribute("title", "Uses a timelocked spending path")
    expect(screen.queryByText("Spending path:")).not.toBeInTheDocument()
  })

  it("names the path it used in its details", () => {
    renderCard(recovery, true)
    const path = screen.getByRole("listitem")
    // The test translator leaves plural forms unresolved.
    expect(within(path).getByText(/^After about 6 .*\(26,280 blocks\)$/)).toBeInTheDocument()
    expect(within(path).getByText("0badc0de")).toBeInTheDocument()
    expect(within(path).getByText(/Keys needed/)).toBeInTheDocument()
    expect(screen.getByText(/such as a recovery or inheritance path\.$/)).toBeInTheDocument()
  })

  it("lists every path and both timelocks of a path that needed two", () => {
    renderCard({
      paths: [
        {
          path_id: "0123abcd4567ef89",
          signers: "0badc0de",
          timelocks: [
            { kind: "relative_blocks", blocks: 144 },
            { kind: "absolute_time", unix_time: LOCK_TIME },
          ],
        },
        { path_id: null, signers: null, timelocks: [{ kind: "absolute_height", height: 912_345 }] },
      ],
    }, true)

    const [both, unlisted] = screen.getAllByRole("listitem")
    expect(within(both).getByText(/\(144 blocks\)$/)).toBeInTheDocument()
    expect(within(both).getByText(`From ${LOCK_DATE}`)).toBeInTheDocument()
    expect(within(unlisted).getByText("From block 912,345")).toBeInTheDocument()
    expect(within(unlisted).getByText("Path not identified")).toBeInTheDocument()
    expect(within(unlisted).queryByText(/Keys needed/)).not.toBeInTheDocument()
  })

  it("says so when the spend could not be read", () => {
    renderCard({ paths: [{ path_id: null, signers: null, timelocks: [] }] }, true)

    expect(screen.getByText("Timelocked path")).toBeInTheDocument()
    const unread = screen.getByRole("listitem")
    expect(within(unread).getByText("Path not identified")).toBeInTheDocument()
    expect(screen.getByText(/^Canary could not read which path this transaction used\./)).toBeInTheDocument()
    expect(screen.queryByText(/such as a recovery or inheritance path\.$/)).not.toBeInTheDocument()
  })

  it("explains both when one input was read and another was not", () => {
    renderCard({
      paths: [...recovery.paths, { path_id: null, signers: null, timelocks: [] }],
    }, true)

    expect(screen.getAllByRole("listitem")).toHaveLength(2)
    expect(screen.getByText(/such as a recovery or inheritance path\.$/)).toBeInTheDocument()
    expect(screen.getByText(/reported as a spend through a timelocked path\.$/)).toBeInTheDocument()
  })

  it("leaves other transactions unmarked", () => {
    renderCard(null, true)
    expect(screen.queryByText("Timelocked path")).not.toBeInTheDocument()
    expect(screen.queryByText("Spending path:")).not.toBeInTheDocument()
    expect(screen.queryByRole("listitem")).not.toBeInTheDocument()
  })
})
