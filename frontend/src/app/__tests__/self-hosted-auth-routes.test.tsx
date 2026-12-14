import { render, screen, waitFor } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import SignInPage from '../sign-in/page'
import SignOutPage from '../sign-out/page'
import { SELF_HOSTED_ADMIN_EMAIL } from '@/lib/constants'

const mockPush = jest.fn()
const mockUseAuth = jest.fn()

jest.mock('next/navigation', () => ({
  useRouter: () => ({
    push: mockPush,
  }),
}))

jest.mock('../../contexts/auth-context', () => ({
  useAuth: () => mockUseAuth(),
}))

const unauthenticatedSelfHostedAuth = {
  user: null,
  isLoading: false,
  isAuthenticated: false,
  isSelfHostedMode: true,
  login: jest.fn(),
  logout: jest.fn(),
}

describe('self-hosted auth routes', () => {
  beforeEach(() => {
    jest.clearAllMocks()
    mockUseAuth.mockReturnValue({
      ...unauthenticatedSelfHostedAuth,
      login: jest.fn(),
      logout: jest.fn(),
    })
  })

  it('renders self-hosted sign-in with only the password field visible', () => {
    render(<SignInPage />)

    expect(screen.queryByLabelText('Email')).not.toBeInTheDocument()
    expect(screen.getByDisplayValue(SELF_HOSTED_ADMIN_EMAIL)).toHaveAttribute('autocomplete', 'username')
    expect(screen.getByLabelText('Password')).toBeInTheDocument()
    expect(screen.queryByText('Development Mode')).not.toBeInTheDocument()
    expect(screen.queryByRole('button', { name: "Don't have an account? Sign up" })).not.toBeInTheDocument()
    expect(screen.queryByRole('button', { name: 'Forgot your password?' })).not.toBeInTheDocument()
  })

  it('submits self-hosted login with the default admin email and the entered password', async () => {
    const user = userEvent.setup()
    const login = jest.fn().mockResolvedValue(undefined)
    mockUseAuth.mockReturnValue({
      ...unauthenticatedSelfHostedAuth,
      login,
      logout: jest.fn(),
    })

    render(<SignInPage />)

    await user.type(screen.getByLabelText('Password'), 'correct-horse-battery')
    await user.click(screen.getByRole('button', { name: 'Sign in' }))

    await waitFor(() => {
      expect(login).toHaveBeenCalledWith(SELF_HOSTED_ADMIN_EMAIL, 'correct-horse-battery')
    })
  })

  it('redirects authenticated self-hosted users from sign-in to wallets', async () => {
    mockUseAuth.mockReturnValue({
      ...unauthenticatedSelfHostedAuth,
      isAuthenticated: true,
      user: { id: 1, email: SELF_HOSTED_ADMIN_EMAIL, is_admin: true },
      login: jest.fn(),
      logout: jest.fn(),
    })

    render(<SignInPage />)

    await waitFor(() => {
      expect(mockPush).toHaveBeenCalledWith('/wallets')
    })
  })

  it('logs out self-hosted users and redirects to sign-in', async () => {
    const logout = jest.fn().mockResolvedValue(undefined)
    mockUseAuth.mockReturnValue({
      ...unauthenticatedSelfHostedAuth,
      isAuthenticated: true,
      user: { id: 1, email: SELF_HOSTED_ADMIN_EMAIL, is_admin: true },
      login: jest.fn(),
      logout,
    })

    render(<SignOutPage />)

    await waitFor(() => {
      expect(logout).toHaveBeenCalled()
      expect(mockPush).toHaveBeenCalledWith('/sign-in')
    })
  })
})
