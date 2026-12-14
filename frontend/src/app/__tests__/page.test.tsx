import { render, screen, waitFor } from '@testing-library/react'
import HomePage from '../page'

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

jest.mock('../../components/landing-page', () => ({
  __esModule: true,
  default: () => <div data-testid="landing-page" />,
}))

jest.mock('../../components/ui/loading-spinner', () => ({
  LoadingSpinner: () => <div data-testid="loading-spinner" />,
}))

describe('HomePage', () => {
  const originalMode = process.env.NEXT_PUBLIC_CANARY_MODE

  beforeEach(() => {
    jest.clearAllMocks()
  })

  afterEach(() => {
    process.env.NEXT_PUBLIC_CANARY_MODE = originalMode
  })

  describe('website mode', () => {
    beforeEach(() => {
      process.env.NEXT_PUBLIC_CANARY_MODE = 'website'
    })

    it('renders the landing page without probing a session', () => {
      render(<HomePage />)

      expect(screen.getByTestId('landing-page')).toBeInTheDocument()
      expect(screen.queryByTestId('loading-spinner')).not.toBeInTheDocument()
      expect(mockUseAuth).not.toHaveBeenCalled()
      expect(mockPush).not.toHaveBeenCalled()
    })
  })

  describe('self-hosted mode', () => {
    beforeEach(() => {
      process.env.NEXT_PUBLIC_CANARY_MODE = 'self-hosted'
    })

    it('shows a spinner while the session probe is loading', () => {
      mockUseAuth.mockReturnValue({ isAuthenticated: false, isLoading: true, user: null })

      render(<HomePage />)

      expect(screen.getByTestId('loading-spinner')).toBeInTheDocument()
      expect(screen.queryByTestId('landing-page')).not.toBeInTheDocument()
      expect(mockPush).not.toHaveBeenCalled()
    })

    it('sends unauthenticated visitors to sign-in', async () => {
      mockUseAuth.mockReturnValue({ isAuthenticated: false, isLoading: false, user: null })

      render(<HomePage />)

      await waitFor(() => {
        expect(mockPush).toHaveBeenCalledWith('/sign-in')
      })
    })

    it('sends authenticated users to wallets', async () => {
      mockUseAuth.mockReturnValue({
        isAuthenticated: true,
        isLoading: false,
        user: { id: 1, email: 'admin@local', is_admin: true },
      })

      render(<HomePage />)

      await waitFor(() => {
        expect(mockPush).toHaveBeenCalledWith('/wallets')
      })
    })
  })
})
