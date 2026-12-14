import { render, screen, waitFor } from '@testing-library/react'
import { AuthProvider, useAuth } from '../auth-context'
import { api } from '@/lib/api'
import { ApiError } from '@/lib/utils'

const mockPush = jest.fn()

jest.mock('next/navigation', () => ({
  useRouter: () => ({
    push: mockPush,
  }),
}))

jest.mock('@/lib/api', () => ({
  api: {
    getMe: jest.fn(),
    login: jest.fn(),
    logout: jest.fn(),
  },
}))

function AuthProbe() {
  const { user, isAuthenticated, isLoading, isSelfHostedMode } = useAuth()
  return (
    <div
      data-testid="auth-state"
      data-loading={String(isLoading)}
      data-authenticated={String(isAuthenticated)}
      data-self-hosted={String(isSelfHostedMode)}
      data-email={user?.email ?? ''}
    />
  )
}

describe('AuthProvider', () => {
  const originalMode = process.env.NEXT_PUBLIC_CANARY_MODE

  beforeEach(() => {
    jest.clearAllMocks()
    process.env.NEXT_PUBLIC_CANARY_MODE = 'self-hosted'
  })

  afterEach(() => {
    process.env.NEXT_PUBLIC_CANARY_MODE = originalMode
  })

  it('probes the session on mount in self-hosted mode and populates the user', async () => {
    ;(api.getMe as jest.Mock).mockResolvedValue({
      user: { id: 1, email: 'admin@local', is_admin: true },
    })

    render(
      <AuthProvider>
        <AuthProbe />
      </AuthProvider>,
    )

    await waitFor(() => {
      expect(api.getMe).toHaveBeenCalledTimes(1)
      expect(screen.getByTestId('auth-state')).toHaveAttribute('data-authenticated', 'true')
    })

    expect(screen.getByTestId('auth-state')).toHaveAttribute('data-loading', 'false')
    expect(screen.getByTestId('auth-state')).toHaveAttribute('data-self-hosted', 'true')
    expect(screen.getByTestId('auth-state')).toHaveAttribute('data-email', 'admin@local')
  })

  it('clears loading and leaves user null on unauthenticated self-hosted responses', async () => {
    ;(api.getMe as jest.Mock).mockRejectedValue(new ApiError('Unauthorized', 'authentication', 401))

    render(
      <AuthProvider>
        <AuthProbe />
      </AuthProvider>,
    )

    await waitFor(() => {
      expect(screen.getByTestId('auth-state')).toHaveAttribute('data-loading', 'false')
    })

    expect(api.getMe).toHaveBeenCalledTimes(1)
    expect(screen.getByTestId('auth-state')).toHaveAttribute('data-authenticated', 'false')
    expect(mockPush).not.toHaveBeenCalled()
  })

  it('does not probe the backend session in website mode', () => {
    process.env.NEXT_PUBLIC_CANARY_MODE = 'website'

    render(
      <AuthProvider>
        <AuthProbe />
      </AuthProvider>,
    )

    expect(api.getMe).not.toHaveBeenCalled()
    expect(screen.getByTestId('auth-state')).toHaveAttribute('data-loading', 'false')
    expect(screen.getByTestId('auth-state')).toHaveAttribute('data-authenticated', 'false')
    expect(screen.getByTestId('auth-state')).toHaveAttribute('data-self-hosted', 'false')
  })
})
