import { renderHook } from "@testing-library/react"
import { FormatLocaleProvider, useFormatLocale } from "../useFormatLocale"
import { useFormatters } from "../useFormatters"

// next-intl is mocked globally in jest.setup.js; its useLocale() returns "en-US".

describe("useFormatLocale", () => {
  it("falls back to the UI locale without a provider", () => {
    const { result } = renderHook(() => useFormatLocale())
    expect(result.current).toBe("en-US")
  })

  it("returns the provided regional locale", () => {
    const { result } = renderHook(() => useFormatLocale(), {
      wrapper: ({ children }) => <FormatLocaleProvider formatLocale="en-GB">{children}</FormatLocaleProvider>,
    })
    expect(result.current).toBe("en-GB")
  })

  it("drives useFormatters date output", () => {
    const { result } = renderHook(() => useFormatters(), {
      wrapper: ({ children }) => <FormatLocaleProvider formatLocale="en-GB">{children}</FormatLocaleProvider>,
    })
    expect(result.current.locale).toBe("en-GB")
    // 2026-11-26T21:12:00Z rendered day-first in en-GB
    expect(result.current.formatDateTime("2026-11-26T21:12:00Z")).toMatch(/^2[67]\/11\/26/)
  })
})
