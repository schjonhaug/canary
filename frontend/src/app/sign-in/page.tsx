'use client'

import { useEffect, useState } from 'react'
import { useRouter } from 'next/navigation'
import { useAuth } from '@/contexts/auth-context'
import { Button } from '@/components/ui/button'
import { Input } from '@/components/ui/input'
import { Label } from '@/components/ui/label'
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from '@/components/ui/card'
import { ErrorDisplay } from '@/components/ui/error-display'
import { Loader2 } from 'lucide-react'
import Image from 'next/image'
import { useTranslations } from 'next-intl'
import { ApiError, getTranslatedApiError } from '@/lib/utils'
import { SELF_HOSTED_ADMIN_EMAIL } from '@/lib/constants'

export default function SignInPage() {
  const t = useTranslations('auth.signIn')
  const tCommon = useTranslations('common')
  const tErrors = useTranslations('errors.api')
  const { login, isAuthenticated } = useAuth()
  const [password, setPassword] = useState('')
  const [isLoading, setIsLoading] = useState(false)
  const [error, setError] = useState('')
  const router = useRouter()

  // Redirect authenticated users away from sign-in
  useEffect(() => {
    if (isAuthenticated) {
      router.push('/wallets')
    }
  }, [isAuthenticated, router])

  const handleLogin = async (e: React.FormEvent) => {
    e.preventDefault()
    setError('')
    setIsLoading(true)

    try {
      await login(SELF_HOSTED_ADMIN_EMAIL, password)
      // Navigation is handled by the login function in auth context
    } catch (err) {
      if (err instanceof ApiError) {
        setError(getTranslatedApiError(err, tErrors))
      } else {
        setError(err instanceof Error ? err.message : t('loginFailed'))
      }
    } finally {
      setIsLoading(false)
    }
  }

  // Don't render anything while redirecting authenticated users
  if (isAuthenticated) {
    return null
  }
  return (
    <div className="flex min-h-screen items-center justify-center bg-gray-50 px-4">
      <Card className="w-full max-w-md">
        <CardHeader className="space-y-1">
          <div className="flex items-center justify-center mb-4">
            <Image
              src="/images/canary.svg"
              alt="Canary Wallet Logo"
              width={48}
              height={48}
              className="h-12 w-12"
            />
          </div>
          <CardTitle className="text-2xl font-bold text-center">
            {t('title')}
          </CardTitle>
          <CardDescription className="text-center">
            {t('subtitle')}
          </CardDescription>
        </CardHeader>
        <CardContent>
          {error && (
            <ErrorDisplay message={error} variant="inline" className="mb-4" />
          )}

          <form onSubmit={handleLogin} className="space-y-4">
            {/* Hidden username hint so password managers can pair the fixed
                self-hosted username with the visible password field. */}
            <input
              type="email"
              name="username"
              value={SELF_HOSTED_ADMIN_EMAIL}
              autoComplete="username"
              readOnly
              hidden
              tabIndex={-1}
            />
            <div className="space-y-2">
              <Label htmlFor="password">{tCommon('passwordLabel')}</Label>
              <Input
                id="password"
                name="password"
                type="password"
                placeholder={t('passwordPlaceholder')}
                value={password}
                onChange={(e) => setPassword(e.target.value)}
                autoComplete="current-password"
                required
                disabled={isLoading}
              />
            </div>
            <Button
              type="submit"
              className="w-full"
              disabled={isLoading || !password}
            >
              {isLoading ? (
                <>
                  <Loader2 className="mr-2 h-4 w-4 animate-spin" />
                  {t('submitting')}
                </>
              ) : (
                t('submit')
              )}
            </Button>
          </form>
        </CardContent>
      </Card>
    </div>
  )
}
