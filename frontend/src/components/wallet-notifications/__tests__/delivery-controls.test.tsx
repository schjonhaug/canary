import { render } from "@testing-library/react"

import { availableProviders, PROVIDERS, ProviderIcon } from "../delivery-controls"

describe("ProviderIcon", () => {
  it.each(["ntfy", "nostr"] as const)("inverts the %s monochrome icon only in dark mode", (providerName) => {
    const provider = PROVIDERS.find(({ value }) => value === providerName)
    expect(provider).toBeDefined()

    const { container } = render(<ProviderIcon provider={provider!} />)
    const icon = container.querySelector("img")

    expect(icon).toBeInTheDocument()
    expect(icon).toHaveClass("dark:invert")
    expect(icon).not.toHaveClass("invert")
  })

  it("leaves full-color image providers uninverted", () => {
    const provider = {
      imageSrc: "/images/notifications/full-color.svg",
      invertInDarkMode: false,
    } as unknown as (typeof PROVIDERS)[number]

    const { container } = render(<ProviderIcon provider={provider} />)
    const icon = container.querySelector("img")

    expect(icon).toBeInTheDocument()
    expect(icon).not.toHaveClass("dark:invert")
    expect(icon).not.toHaveClass("invert")
  })
})

describe("availableProviders", () => {
  it("offers ntfy plus the providers the backend registered", () => {
    expect(availableProviders([]).map(({ value }) => value)).toEqual(["ntfy"])
    expect(availableProviders(["nostr", "webhook", "telegram"]).map(({ value }) => value)).toEqual([
      "ntfy",
      "nostr",
      "webhook",
      "telegram",
    ])
  })

  it("never offers retired SMS or email delivery", () => {
    const values = availableProviders(["sms", "email", "twilio", "nostr"]).map(({ value }) => value)

    expect(values).toEqual(["ntfy", "nostr"])
    expect(PROVIDERS.map(({ value }) => value)).not.toEqual(expect.arrayContaining(["sms", "email"]))
  })
})
