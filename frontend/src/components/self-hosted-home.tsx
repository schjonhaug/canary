'use client'

import { useEffect } from 'react'
import { useRouter } from 'next/navigation'
import { useTranslations } from 'next-intl'
import { useAuth } from '@/contexts/auth-context'
import { LoadingSpinner } from '@/components/ui/loading-spinner'

// The self-hosted app has no landing page: send visitors to their wallets or to sign-in.
export function SelfHostedHome() {
  const { isAuthenticated, isLoading } = useAuth()
  const router = useRouter()
  const tCommon = useTranslations('common')

  useEffect(() => {
    if (isLoading) {
      return
    }

    router.push(isAuthenticated ? '/wallets' : '/sign-in')
  }, [isAuthenticated, isLoading, router])

  return (
    <div className="flex h-screen items-center justify-center">
      <div className="text-center">
        <LoadingSpinner size="lg" className="mx-auto" />
        <p className="mt-4 text-gray-600">{tCommon('loading')}</p>
      </div>
    </div>
  )
}
