import React from 'react'
import { render, screen, within } from '@testing-library/react'
import { TransactionDetails } from '../transaction-details'
import { NotificationStatus, Transaction } from '../../types'

jest.mock('next-intl', () => ({
  useTranslations: () => (key: string) => key,
}))

jest.mock('@/hooks/useFormatters', () => ({
  useFormatters: () => ({
    formatTransactionAmount: (amount: number) => `${amount} sats`,
    formatDateTime: (value: number | string) => String(value),
  }),
}))

jest.mock('@/hooks/useTxExplorer', () => ({
  useTxExplorer: () => ({
    name: 'Mempool',
    baseUrl: 'https://mempool.space',
  }),
}))

const transaction: Transaction = {
  txid: 'a'.repeat(64),
  wallet_checksum: 'wallet-1',
  wallet_name: 'Primary wallet',
  transaction_type: 'receive',
  amount_sats: 1234,
  fee_sats: null,
  block_height: 1,
  first_seen_at: 1000,
  confirmed_at: 1001,
  parent_txid: null,
  transaction_status: 'confirmed',
  replaced_by_txid: null,
  replaced_at: null,
  notification_status: [],
  label: 'rent',
}

describe('TransactionDetails label editor', () => {
  it('hides the label editor when onLabelChange is omitted', () => {
    render(<TransactionDetails transaction={transaction} isExpanded />)

    expect(screen.queryByLabelText('label:')).not.toBeInTheDocument()
  })

  it('shows the label editor when onLabelChange is provided', () => {
    render(
      <TransactionDetails
        transaction={transaction}
        isExpanded
        onLabelChange={async () => undefined}
      />
    )

    expect(screen.getByLabelText('label:')).toBeInTheDocument()
  })
})

describe('TransactionDetails delivery timeline', () => {
  const delivery = (contact_name: string, notification_type: string): NotificationStatus => ({
    contact_name,
    provider_name: 'ntfy',
    status: 'sent',
    error_message: null,
    created_at: '2026-01-01T00:00:00Z',
    notification_type,
  })

  const group = (heading: string) => {
    const box = screen.getByRole('heading', { name: new RegExp(`^${heading}`) }).parentElement
    if (!box) throw new Error(`no group under ${heading}`)
    return within(box)
  }

  it.each(['sending', 'receiving', 'rbf', 'cpfp', 'pending'])(
    'lists a %s alert under the first-seen step',
    (notificationType) => {
      render(
        <TransactionDetails
          transaction={transaction}
          isExpanded
          notifications={[delivery('Alice', notificationType), delivery('Bob', 'received')]}
        />
      )

      expect(group('timeline.pending').getByText('Alice:')).toBeInTheDocument()
      expect(group('timeline.pending').queryByText('Bob:')).not.toBeInTheDocument()
      expect(group('timeline.confirmed').getByText('Bob:')).toBeInTheDocument()
      expect(group('timeline.confirmed').queryByText('Alice:')).not.toBeInTheDocument()
    }
  )

  it.each(['sent', 'received', 'confirmed'])(
    'lists a %s alert under the confirmed step only',
    (notificationType) => {
      render(
        <TransactionDetails
          transaction={transaction}
          isExpanded
          notifications={[delivery('Alice', notificationType)]}
        />
      )

      expect(group('timeline.confirmed').getByText('Alice:')).toBeInTheDocument()
      expect(
        screen.queryByRole('heading', { name: /^timeline\.pending/ })
      ).not.toBeInTheDocument()
    }
  )
})
