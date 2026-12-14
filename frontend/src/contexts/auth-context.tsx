'use client'

import React, { createContext, useContext, useState, useEffect, useCallback, ReactNode } from 'react'
import { useRouter } from 'next/navigation'
import { api, type AuthUser } from '@/lib/api'
import { ApiError } from '@/lib/utils'
import { setStoredLocale, clearStoredLocale } from '@/lib/locale'
import { type Locale, locales } from '@/i18n/config'
import { getCanaryMode } from '@/lib/canary-mode'
import { invalidateTxExplorerCache } from '@/hooks/useTxExplorer'
import { resetNotificationDraftSessions } from '@/components/wallet-notifications/notification-draft-store'

type User = AuthUser

interface AuthContextType {
  user: User | null
  isLoading: boolean
  isAuthenticated: boolean
  isSelfHostedMode: boolean
  login: (email: string, password: string) => Promise<void>
  logout: () => Promise<void>
}

const AuthContext = createContext<AuthContextType | undefined>(undefined)

export function AuthProvider({ children }: { children: ReactNode }) {
  // Validates NEXT_PUBLIC_CANARY_MODE and throws on a missing or unknown value.
  const isSelfHostedMode = getCanaryMode() === 'self-hosted'
  const [user, setUser] = useState<User | null>(null)
  // The website build has no backend, so there is no session to probe.
  const [isLoading, setIsLoading] = useState(isSelfHostedMode)
  const router = useRouter()

  useEffect(() => {
    invalidateTxExplorerCache()
  }, [user?.id])

  // Sync locale cookie from user's stored preference (used on page refresh when already logged in)
  const syncLocaleFromUser = useCallback((userData: User) => {
    if (userData.preferred_language && locales.includes(userData.preferred_language as Locale)) {
      setStoredLocale(userData.preferred_language as Locale)
    }
  }, [])

  const fetchUser = useCallback(async (): Promise<boolean> => {
    try {
      const { user: userData } = await api.getMe()
      setUser(userData)
      syncLocaleFromUser(userData)
      return true
    } catch (error) {
      // Clear user state on 401/403 authentication errors - session is invalid or expired
      // This is expected when not logged in, so don't log as error
      if (error instanceof ApiError && error.isAuthError()) {
        setUser(null)
      } else {
        // Only log unexpected errors
        console.error('Failed to fetch user:', error)
      }
      return false
    } finally {
      setIsLoading(false)
    }
  }, [syncLocaleFromUser])

  // Check for existing session on mount by calling /api/auth/me
  // The HttpOnly cookie will be sent automatically with the request
  useEffect(() => {
    if (!isSelfHostedMode) return
    fetchUser()
  }, [fetchUser, isSelfHostedMode])

  const login = async (email: string, password: string) => {
    // The login API will set an HttpOnly cookie with the JWT
    const data = await api.login(email, password)
    resetNotificationDraftSessions()
    setUser(data.user)
    router.push('/wallets')
  }

  const logout = async () => {
    try {
      // The logout API will clear the HttpOnly cookie.
      await api.logout()
    } catch (error) {
      if (!(error instanceof ApiError && error.isAuthError())) {
        console.error('Logout error:', error)
      }
    }

    // Clear locale cookie so next user doesn't inherit this user's language
    clearStoredLocale()
    resetNotificationDraftSessions()

    setUser(null)
    // Don't redirect here - let the calling component handle navigation
  }

  return (
    <AuthContext.Provider
      value={{
        user,
        isLoading,
        // Derive isAuthenticated from validated user state, not token presence
        isAuthenticated: !!user,
        isSelfHostedMode,
        login,
        logout,
      }}
    >
      {children}
    </AuthContext.Provider>
  )
}

export function useAuth() {
  const context = useContext(AuthContext)
  if (context === undefined) {
    throw new Error('useAuth must be used within an AuthProvider')
  }
  return context
}
