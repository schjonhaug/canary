import React from "react"
import { render, screen, waitFor } from "@testing-library/react"
import userEvent from "@testing-library/user-event"

import {
  SpendingPathsCard,
  approximateDuration,
  parseLeadDays,
} from "../wallet-detail/spending-paths-card"
import { api } from "@/lib/api"
import type { SpendingPath, SpendingPathsResponse } from "@/types"

jest.mock("@/lib/api", () => ({
  ApiError: class ApiError extends Error {
    errorCode = null
    getUserFriendlyMessage() { return this.message }
  },
  api: {
    getSpendingPaths: jest.fn(),
    updateTimelockReminders: jest.fn(),
  },
}))

const mockApi = api as jest.Mocked<typeof api>

// Midday UTC, so the date is the same in every test time zone.
const SEPTEMBER_1_2027 = 1_819_756_800 + 12 * 3600

const anyTime: SpendingPath = {
  id: "primary",
  signers: "2-of-3 (73c5da0a, f00dbabe, 0badc0de)",
  fingerprints: ["73c5da0a", "f00dbabe", "0badc0de"],
  min_signatures: 2,
  timelocks: [],
  reminders: false,
  coins_open: 0,
  coins_waiting: 0,
  coins_unconfirmed: 0,
  next_opening_height: null,
  next_opening_unix: null,
}

const recovery: SpendingPath = {
  id: "recovery",
  signers: "0badc0de",
  fingerprints: ["0badc0de"],
  min_signatures: null,
  timelocks: [{ kind: "relative_blocks", blocks: 52560 }],
  reminders: true,
  coins_open: 0,
  coins_waiting: 2,
  coins_unconfirmed: 0,
  next_opening_height: 912345,
  next_opening_unix: SEPTEMBER_1_2027,
}

function response(overrides: Partial<SpendingPathsResponse> = {}): SpendingPathsResponse {
  return {
    status: "ok",
    paths: [anyTime, recovery],
    reminders: { enabled: true, lead_days: [30, 7] },
    coins_counted: true,
    ...overrides,
  }
}

function renderCard(canEdit = true) {
  return render(<SpendingPathsCard walletChecksum="vault123" canEdit={canEdit} />)
}

describe("SpendingPathsCard", () => {
  beforeEach(() => {
    jest.clearAllMocks()
    mockApi.getSpendingPaths.mockResolvedValue(response())
  })

  it("renders nothing for wallets without a timelocked path", async () => {
    mockApi.getSpendingPaths.mockResolvedValue(response({ status: "none", paths: [] }))
    const { container } = renderCard()
    await waitFor(() => expect(mockApi.getSpendingPaths).toHaveBeenCalledWith("vault123"))
    expect(container).toBeEmptyDOMElement()
  })

  it("lists each path with its signers and when it opens for the oldest coin", async () => {
    renderCard()
    expect(await screen.findByRole("region", { name: "Spending paths" })).toBeInTheDocument()
    expect(screen.getByText("Any time")).toBeInTheDocument()
    expect(screen.getByText("2-of-3 (73c5da0a, f00dbabe, 0badc0de)")).toBeInTheDocument()
    expect(screen.getByText(/^After about 12 .*\(52,560 blocks\)$/)).toBeInTheDocument()
    expect(screen.getByText(/^Opens for the oldest coin around Sep 1, 2027 \(/)).toBeInTheDocument()
    expect(screen.getByText(/at about 10 minutes per block/)).toBeInTheDocument()
    expect(screen.queryByText("Timelock open")).not.toBeInTheDocument()
  })

  it("warns when a timelocked path can already spend coins", async () => {
    mockApi.getSpendingPaths.mockResolvedValue(response({
      paths: [anyTime, { ...recovery, coins_open: 1, coins_waiting: 1 }],
    }))
    renderCard()
    expect(await screen.findByText("Timelock open")).toBeInTheDocument()
    expect(screen.getByText(/^Open now for 1/)).toBeInTheDocument()
    expect(screen.getByText(/to a new address in this wallet to restart the countdown\./)).toBeInTheDocument()
    expect(screen.getByText(/^Opens for the next coin around Sep 1, 2027 \(/)).toBeInTheDocument()
  })

  it("shows fixed dates without restart advice", async () => {
    mockApi.getSpendingPaths.mockResolvedValue(response({
      paths: [anyTime, {
        ...recovery,
        timelocks: [{ kind: "absolute_time", unix_time: SEPTEMBER_1_2027 }],
        next_opening_height: null,
      }],
    }))
    renderCard()
    expect(await screen.findByText("From Sep 1, 2027")).toBeInTheDocument()
    expect(screen.getByText(/^Opens on Sep 1, 2027 \(/)).toBeInTheDocument()
    expect(screen.queryByText(/restart the countdown/)).not.toBeInTheDocument()
    expect(screen.queryByText(/per block/)).not.toBeInTheDocument()
  })

  it("shows both timelocks of a path that needs two", async () => {
    mockApi.getSpendingPaths.mockResolvedValue(response({
      paths: [anyTime, {
        ...recovery,
        timelocks: [
          { kind: "relative_blocks", blocks: 4320 },
          { kind: "absolute_height", height: 900000 },
        ],
        next_opening_height: 900001,
      }],
    }))
    renderCard()
    expect(await screen.findByText(/^After about 30 .*\(4,320 blocks\)$/)).toBeInTheDocument()
    expect(screen.getByText("From block 900,000")).toBeInTheDocument()
    expect(screen.getByText(/^Opens for the oldest coin around Sep 1, 2027 \(/)).toBeInTheDocument()
    expect(screen.getByText(/per block/)).toBeInTheDocument()
  })

  it("says when coins are not confirmed or not counted yet", async () => {
    mockApi.getSpendingPaths.mockResolvedValue(response({
      paths: [anyTime, { ...recovery, coins_waiting: 0, coins_unconfirmed: 1, next_opening_unix: null }],
    }))
    const { unmount } = renderCard()
    expect(await screen.findByText("No confirmed coins yet")).toBeInTheDocument()
    unmount()

    mockApi.getSpendingPaths.mockResolvedValue(response({ coins_counted: false }))
    renderCard()
    expect(await screen.findByText("Coins are counted at the next sync.")).toBeInTheDocument()
  })

  it("marks short relative timelocks as not covered by reminders", async () => {
    mockApi.getSpendingPaths.mockResolvedValue(response({
      paths: [anyTime, { ...recovery, timelocks: [{ kind: "relative_blocks", blocks: 144 }], reminders: false }],
    }))
    renderCard()
    expect(await screen.findByText(/^After about 24 .*\(144 blocks\)$/)).toBeInTheDocument()
    expect(screen.getByText("No reminders: timelocks under 30 days are not covered.")).toBeInTheDocument()
  })

  it("explains policies that are too complex to list", async () => {
    mockApi.getSpendingPaths.mockResolvedValue(response({ status: "too_complex", paths: [] }))
    renderCard()
    expect(await screen.findByText(/too complex to list here/)).toBeInTheDocument()
    expect(screen.queryByRole("switch")).not.toBeInTheDocument()
  })

  it("saves new reminder timing, largest first and without duplicates", async () => {
    const user = userEvent.setup()
    mockApi.updateTimelockReminders.mockResolvedValue({ enabled: true, lead_days: [60, 14] })
    renderCard()
    expect(await screen.findByText(/^Remind 30 and 7 /)).toBeInTheDocument()

    await user.click(screen.getByRole("button", { name: "Change timing" }))
    const field = screen.getByLabelText("Days before opening")
    expect(field).toHaveValue("30, 7")
    await user.clear(field)
    await user.type(field, "14, 60 14")
    await user.click(screen.getByRole("button", { name: "Save" }))

    expect(mockApi.updateTimelockReminders).toHaveBeenCalledWith("vault123", { enabled: true, lead_days: [60, 14] })
    expect(await screen.findByRole("status")).toHaveTextContent("Reminder timing saved")
    expect(screen.getByText(/^Remind 60 and 14 /)).toBeInTheDocument()
    expect(screen.queryByLabelText("Days before opening")).not.toBeInTheDocument()
  })

  it("rejects invalid timing without calling the server", async () => {
    const user = userEvent.setup()
    renderCard()
    await user.click(await screen.findByRole("button", { name: "Change timing" }))
    const field = screen.getByLabelText("Days before opening")
    await user.clear(field)
    await user.type(field, "0, 400")
    await user.click(screen.getByRole("button", { name: "Save" }))

    expect(screen.getByRole("alert")).toHaveTextContent("Enter up to 5 values from 1 to 365 days.")
    expect(field).toHaveAttribute("aria-invalid", "true")
    expect(mockApi.updateTimelockReminders).not.toHaveBeenCalled()
  })

  it("moves focus into the timing field and back to its button", async () => {
    const user = userEvent.setup()
    renderCard()
    await user.click(await screen.findByRole("button", { name: "Change timing" }))
    expect(screen.getByLabelText("Days before opening")).toHaveFocus()

    await user.keyboard("{Escape}")
    expect(screen.queryByLabelText("Days before opening")).not.toBeInTheDocument()
    expect(screen.getByRole("button", { name: "Change timing" })).toHaveFocus()
    expect(mockApi.updateTimelockReminders).not.toHaveBeenCalled()
  })

  it("turns reminders off and keeps the timing", async () => {
    const user = userEvent.setup()
    mockApi.updateTimelockReminders.mockResolvedValue({ enabled: false, lead_days: [30, 7] })
    renderCard()
    await user.click(await screen.findByRole("switch", { name: "Send timelock reminders" }))

    expect(mockApi.updateTimelockReminders).toHaveBeenCalledWith("vault123", { enabled: false, lead_days: [30, 7] })
    expect(await screen.findByText("No timelock reminders for this wallet.")).toBeInTheDocument()
    expect(screen.queryByRole("button", { name: "Change timing" })).not.toBeInTheDocument()
  })

  it("shows the reminder settings read-only when the user cannot edit", async () => {
    renderCard(false)
    expect(await screen.findByRole("switch", { name: "Send timelock reminders" })).toBeDisabled()
    expect(screen.queryByRole("button", { name: "Change timing" })).not.toBeInTheDocument()
  })

  it("offers a retry when the paths cannot be loaded", async () => {
    const user = userEvent.setup()
    mockApi.getSpendingPaths.mockRejectedValueOnce(new Error("offline"))
    renderCard()
    expect(await screen.findByRole("alert")).toHaveTextContent("Could not load spending paths.")

    await user.click(screen.getByRole("button", { name: "Try again" }))
    expect(await screen.findByText("Any time")).toBeInTheDocument()
    expect(mockApi.getSpendingPaths).toHaveBeenCalledTimes(2)
  })
})

describe("parseLeadDays", () => {
  it("accepts up to five whole days from 1 to 365", () => {
    expect(parseLeadDays("7, 30")).toEqual([30, 7])
    expect(parseLeadDays(" 1;365 ")).toEqual([365, 1])
    expect(parseLeadDays("")).toEqual([])
    expect(parseLeadDays("1, 2, 3, 4, 5, 5")).toEqual([5, 4, 3, 2, 1])
  })

  it("rejects anything else", () => {
    expect(parseLeadDays("0")).toBeNull()
    expect(parseLeadDays("366")).toBeNull()
    expect(parseLeadDays("7.5")).toBeNull()
    expect(parseLeadDays("-7")).toBeNull()
    expect(parseLeadDays("seven")).toBeNull()
    expect(parseLeadDays("1, 2, 3, 4, 5, 6")).toBeNull()
  })
})

describe("approximateDuration", () => {
  it("rounds to the unit a person would use", () => {
    expect(approximateDuration(144 * 600)).toEqual({ unit: "hours", count: 24 })
    expect(approximateDuration(4320 * 600)).toEqual({ unit: "days", count: 30 })
    expect(approximateDuration(52560 * 600)).toEqual({ unit: "months", count: 12 })
    expect(approximateDuration(3 * 365 * 86400)).toEqual({ unit: "years", count: 3 })
  })
})
