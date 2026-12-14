import { render, screen } from '@testing-library/react'
import DonationsPage from '../page'

describe('DonationsPage', () => {
  it('always links donation buttons to https://canarybitcoin.com', () => {
    render(<DonationsPage />)

    expect(screen.getByRole('link', { name: 'Donate once' })).toHaveAttribute(
      'href',
      'https://canarybitcoin.com/api/donations/one-time',
    )
    expect(screen.getByRole('link', { name: '$5/month' })).toHaveAttribute(
      'href',
      'https://canarybitcoin.com/api/donations/recurring',
    )
  })
})
