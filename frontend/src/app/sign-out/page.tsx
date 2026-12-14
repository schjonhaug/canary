'use client'

import { useEffect } from 'react'
import { useRouter } from 'next/navigation'
import { useAuth } from '@/contexts/auth-context'

export default function SignOutPage() {
  const { logout } = useAuth()
  const router = useRouter()

  useEffect(() => {
    const performSignOut = async () => {
      try {
        await logout()
      } catch (error) {
        console.error('Sign out error:', error)
      } finally {
        router.push('/sign-in')
      }
    }

    performSignOut()
  }, [logout, router])

  return null
}
