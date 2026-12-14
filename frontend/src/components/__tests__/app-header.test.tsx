import { render, screen } from '@testing-library/react'
import { AppHeader } from '../app-header'

const mockUseAuth = jest.fn()
const mockUsePathname = jest.fn()

jest.mock('next/navigation', () => ({
  usePathname: () => mockUsePathname(),
}))

jest.mock('../../contexts/auth-context', () => ({
  useAuth: () => mockUseAuth(),
}))

jest.mock('../user-dropdown', () => ({
  UserDropdown: () => <div data-testid="user-dropdown" />,
}))

describe('AppHeader', () => {
  beforeEach(() => {
    jest.clearAllMocks()
    mockUsePathname.mockReturnValue('/wallets')
  })

  it('does not render a standalone settings button', () => {
    mockUseAuth.mockReturnValue({
      user: { id: 1, email: 'admin@local', is_admin: true },
    })

    render(<AppHeader />)

    expect(screen.queryByRole('button', { name: 'Settings' })).not.toBeInTheDocument()
    expect(screen.getByTestId('user-dropdown')).toBeInTheDocument()
  })

  it('keeps the add wallet button available for authenticated users', () => {
    mockUseAuth.mockReturnValue({
      user: { id: 1, email: 'admin@local', is_admin: true },
    })

    render(<AppHeader />)

    expect(screen.getByRole('button', { name: 'Add Wallet' })).toBeInTheDocument()
  })

  it('hides the add wallet button on the add wallet page', () => {
    mockUsePathname.mockReturnValue('/wallets/add')
    mockUseAuth.mockReturnValue({
      user: { id: 1, email: 'admin@local', is_admin: true },
    })

    render(<AppHeader />)

    expect(screen.queryByRole('button', { name: 'Add Wallet' })).not.toBeInTheDocument()
  })

  it('hides the add wallet button while signed out', () => {
    mockUseAuth.mockReturnValue({ user: null })

    render(<AppHeader />)

    expect(screen.queryByRole('button', { name: 'Add Wallet' })).not.toBeInTheDocument()
  })
})
