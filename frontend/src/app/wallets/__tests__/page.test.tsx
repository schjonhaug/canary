import React from 'react'
import { render, screen, waitFor } from '@testing-library/react'
import WalletsPage from '../page'
import type { Wallet } from '../../../types'

const mockPush = jest.fn()
const mockUseAuth = jest.fn()
const mockUseWalletsContext = jest.fn()

jest.mock('next/navigation', () => ({
  useRouter: () => ({
    push: mockPush,
  }),
}))

jest.mock('../../../contexts/auth-context', () => ({
  useAuth: () => mockUseAuth(),
}))

jest.mock('../../../contexts/wallets-context', () => ({
  useWalletsContext: () => mockUseWalletsContext(),
}))

jest.mock('../../../components/wallet-cards', () => ({
  WalletCards: () => <div data-testid="wallet-cards" />,
}))

jest.mock('../../../components/wallet-onboarding', () => ({
  WalletOnboarding: () => <div data-testid="wallet-onboarding" />,
}))

jest.mock('../../../components/ui/loading-spinner', () => ({
  LoadingSpinner: () => <div data-testid="loading-spinner" />,
}))

jest.mock('../../../hooks/useFormatters', () => ({
  useFormatters: () => ({
    formatBitcoinAmount: (value: number) => `${value} sats`,
    formatFiatAmount: (value: number, currency: string) => `${value} ${currency}`,
    locale: 'en-US',
  }),
}))

describe('WalletsPage', () => {
  const wallets: Wallet[] = [
    {
      checksum: 'wallet-1',
      name: 'Wallet 1',
      descriptor: 'wpkh([abcd/84h/0h/0h]xpub/0/*)',
      wallet_filename: 'wallet-1',
      hex_color: '#f59e0b',
      created_at: '2024-01-01T00:00:00Z',
      balance_total: 1000,
      last_activity: null,
      status: 'ready',
      contact_count: 1,
      is_active: true,
      wallet_type: 'descriptor',
    },
    {
      checksum: 'wallet-2',
      name: 'Wallet 2',
      descriptor: 'wpkh([abcd/84h/0h/0h]xpub/0/*)',
      wallet_filename: 'wallet-2',
      hex_color: '#f59e0b',
      created_at: '2024-01-02T00:00:00Z',
      balance_total: 2000,
      last_activity: null,
      status: 'ready',
      contact_count: 1,
      is_active: true,
      wallet_type: 'descriptor',
    },
  ]

  beforeEach(() => {
    mockPush.mockClear()
    mockUseWalletsContext.mockReturnValue({
      wallets,
      error: null,
      lastUpdate: null,
      isConnected: true,
      isLoading: false,
      refetchWallets: jest.fn(),
    })
    mockUseAuth.mockReturnValue({
      isAuthenticated: true,
      isLoading: false,
      user: { id: 1, email: 'admin@local', is_admin: true },
      isSelfHostedMode: true,
    })
  })

  it('renders wallet summary and cards without cloud wallet limits', () => {
    render(<WalletsPage />)

    expect(screen.getByRole('heading', { name: 'Wallets' })).toBeInTheDocument()
    expect(screen.getByTestId('wallet-cards')).toBeInTheDocument()
    expect(screen.queryByLabelText(/wallets used/)).not.toBeInTheDocument()
  })

  it('renders onboarding when no wallets exist', () => {
    mockUseWalletsContext.mockReturnValue({
      wallets: [],
      error: null,
      lastUpdate: null,
      isConnected: true,
      isLoading: false,
      refetchWallets: jest.fn(),
    })

    render(<WalletsPage />)

    expect(screen.getByTestId('wallet-onboarding')).toBeInTheDocument()
    expect(screen.queryByTestId('wallet-cards')).not.toBeInTheDocument()
  })

  it('shows a loading spinner while auth or wallets are loading', () => {
    mockUseAuth.mockReturnValue({
      isAuthenticated: false,
      isLoading: true,
      user: null,
      isSelfHostedMode: true,
    })

    render(<WalletsPage />)

    expect(screen.getByTestId('loading-spinner')).toBeInTheDocument()
  })

  it('redirects unauthenticated users to sign-in', async () => {
    mockUseAuth.mockReturnValue({
      isAuthenticated: false,
      isLoading: false,
      user: null,
      isSelfHostedMode: true,
    })

    render(<WalletsPage />)

    await waitFor(() => {
      expect(mockPush).toHaveBeenCalledWith('/sign-in')
    })
    expect(screen.queryByTestId('wallet-cards')).not.toBeInTheDocument()
  })

  it('renders a connection warning banner when disconnected from the backend', () => {
    mockUseWalletsContext.mockReturnValue({
      wallets,
      error: null,
      lastUpdate: 1700000000,
      isConnected: false,
      isLoading: false,
      refetchWallets: jest.fn(),
    })

    render(<WalletsPage />)

    expect(screen.getByText('Backend Connection Lost')).toBeInTheDocument()
  })
})
