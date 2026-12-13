import { render, screen } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import LandingPage from '../landing-page'
import { installOptions, sourceOption } from '@/lib/install-options'

describe('LandingPage', () => {
  beforeEach(() => {
    render(<LandingPage />)
  })

  it('presents self-hosted installation as the sole journey', () => {
    expect(screen.getByRole('heading', { level: 1, name: 'Know when your bitcoin moves.' })).toBeInTheDocument()
    expect(screen.getByText('Private Bitcoin monitoring')).toBeInTheDocument()
    expect(screen.getByText(/Self-hosting is the Bitcoin way/)).toBeInTheDocument()
    expect(screen.getAllByRole('link', { name: /Install Canary/ })[0]).toHaveAttribute('href', '#install')
    expect(screen.getByRole('link', { name: /Donate/ })).toHaveAttribute('href', '/donations')
  })

  it('links to donations and GitHub from desktop and mobile navigation', async () => {
    expect(screen.getAllByRole('link', { name: 'Donations' })[0]).toHaveAttribute('href', '/donations')
    expect(screen.getAllByRole('link', { name: sourceOption.name })[0]).toHaveAttribute('href', sourceOption.url)

    await userEvent.click(screen.getByRole('button', { name: 'Open navigation menu' }))
    expect(screen.getByRole('menuitem', { name: 'Donations' })).toHaveAttribute('href', '/donations')
    expect(screen.getByRole('menuitem', { name: sourceOption.name })).toHaveAttribute('href', sourceOption.url)
  })

  it.each(installOptions)('renders the $name production install entry safely', (option) => {
    const link = screen.getByRole('link', { name: new RegExp(option.name, 'i') })

    expect(link).toHaveAttribute('href', option.url)
    expect(link).toHaveAttribute('target', '_blank')
    expect(link).toHaveAttribute('rel', expect.stringContaining('noopener'))
    expect(link).toHaveAttribute('rel', expect.stringContaining('noreferrer'))
  })

  it('documents supported wallets and self-hosted notification channels', () => {
    expect(screen.getByText(/Single-sig and multisig wallets are both supported/)).toBeInTheDocument()
    expect(screen.getByText(/watch-only monitoring of single-sig and multisig wallets/)).toBeInTheDocument()
    expect(screen.getByText('Canary supports ntfy, Nostr, Telegram, and webhooks.')).toBeInTheDocument()
  })

  it('states the privacy boundaries precisely', () => {
    expect(screen.getByText('Canary stores descriptors, XPUBs, addresses, balances, and transaction history on infrastructure you control. A configured notification can still send selected event details to its delivery service.')).toBeInTheDocument()
    expect(screen.getByText('Canary never needs private keys or seed phrases and cannot authorize a Bitcoin transaction.')).toBeInTheDocument()
    expect(screen.getByText('Notification services can learn connection metadata and, depending on configuration, message content. ntfy servers, Telegram, Nostr relays, and webhook operators each see different information.')).toBeInTheDocument()
  })

  it('does not render Cloud, Private, pricing, demo, contact, or auth links', () => {
    const hrefs = screen.getAllByRole('link').map((link) => link.getAttribute('href'))
    for (const removedRoute of ['/cloud', '/private', '/demo', '/contact', '/sign-in', '/sign-up']) {
      expect(hrefs).not.toContain(removedRoute)
    }

    expect(screen.queryByText(/Canary Cloud/i)).not.toBeInTheDocument()
    expect(screen.queryByText(/Canary Private/i)).not.toBeInTheDocument()
    expect(screen.queryByText(/Email alerts/i)).not.toBeInTheDocument()
    expect(screen.queryByText(/SMS alerts/i)).not.toBeInTheDocument()
    expect(screen.queryByText(/30-Day Free Trial/i)).not.toBeInTheDocument()
    expect(screen.queryByText(/Try the demo/i)).not.toBeInTheDocument()
  })
})
