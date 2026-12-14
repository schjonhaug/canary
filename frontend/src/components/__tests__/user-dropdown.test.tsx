import { render, screen } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { UserDropdown } from '../user-dropdown'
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

describe('UserDropdown', () => {
  beforeEach(() => {
    jest.clearAllMocks()
  })

  it('shows Settings and Sign out for the self-hosted admin', async () => {
    const user = userEvent.setup()
    mockUseAuth.mockReturnValue({
      user: { id: 1, email: SELF_HOSTED_ADMIN_EMAIL, name: 'Admin', is_admin: true },
    })

    render(<UserDropdown />)

    expect(screen.getByRole('button', { name: /admin/i })).toBeInTheDocument()
    expect(screen.queryByText(SELF_HOSTED_ADMIN_EMAIL)).not.toBeInTheDocument()

    await user.click(screen.getByRole('button', { name: /admin/i }))

    expect(screen.getAllByText('Admin')).toHaveLength(2)
    expect(screen.queryByText(SELF_HOSTED_ADMIN_EMAIL)).not.toBeInTheDocument()
    expect(screen.getByRole('link', { name: 'Settings' })).toHaveAttribute('href', '/settings')
    expect(screen.getAllByRole('link')).toHaveLength(1)

    await user.click(screen.getByRole('menuitem', { name: 'Sign out' }))

    expect(mockPush).toHaveBeenCalledWith('/sign-out')
  })

  it('shows the email for a non-admin account name', async () => {
    const user = userEvent.setup()
    mockUseAuth.mockReturnValue({
      user: { id: 2, email: 'user@example.com', name: 'Other User', is_admin: false },
    })

    render(<UserDropdown />)

    await user.click(screen.getByRole('button', { name: /other user/i }))

    expect(screen.getByText('user@example.com')).toBeInTheDocument()
    expect(screen.getByRole('link', { name: 'Settings' })).toHaveAttribute('href', '/settings')
    expect(screen.getByRole('menuitem', { name: 'Sign out' })).toBeInTheDocument()
  })
})
