'use client'

import { useState } from 'react'
import { useAuth } from '@/contexts/auth-context'
import { useRouter } from 'next/navigation'
import { Button } from '@/components/ui/button'
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuSeparator,
  DropdownMenuTrigger,
} from '@/components/ui/dropdown-menu'
import { User, LogOut, ChevronDown, Settings } from 'lucide-react'
import { SELF_HOSTED_ADMIN_EMAIL } from '@/lib/constants'
import Link from 'next/link'
import { useTranslations } from 'next-intl'

export function UserDropdown() {
  const { user } = useAuth()
  const router = useRouter()
  const [isOpen, setIsOpen] = useState(false)
  const tNav = useTranslations('nav')

  if (!user) {
    return null
  }

  const isSelfHostedAdmin = user.email.toLowerCase() === SELF_HOSTED_ADMIN_EMAIL.toLowerCase()
  const displayName = isSelfHostedAdmin ? tNav('adminLabel') : (user.name || user.email)

  return (
    <DropdownMenu open={isOpen} onOpenChange={setIsOpen}>
      <DropdownMenuTrigger asChild>
        <Button 
          variant="ghost" 
          className="flex items-center gap-2 px-3"
        >
          <User className="h-4 w-4" />
          <span className="max-w-[150px] truncate">{displayName}</span>
          <ChevronDown className={`h-4 w-4 transition-transform ${isOpen ? 'rotate-180' : ''}`} />
        </Button>
      </DropdownMenuTrigger>
      <DropdownMenuContent align="end" className="w-64">
        <div className="flex items-start justify-between gap-2 p-3">
          <div className="flex flex-col space-y-1 leading-none min-w-0 flex-1">
            {(user.name || isSelfHostedAdmin) && (
              <p className="text-sm font-medium truncate">{displayName}</p>
            )}
            {!isSelfHostedAdmin && (
              <p className="text-xs text-muted-foreground truncate">{user.email}</p>
            )}
          </div>
        </div>
        
        <DropdownMenuSeparator />

        <Link href="/settings" className="block">
          <DropdownMenuItem className="cursor-pointer">
            <Settings className="mr-2 h-4 w-4" />
            <span>{tNav('settings')}</span>
          </DropdownMenuItem>
        </Link>

        <DropdownMenuSeparator />

        <DropdownMenuItem
          className="cursor-pointer"
          onClick={() => router.push('/sign-out')}
        >
          <LogOut className="mr-2 h-4 w-4" />
          <span>{tNav('signOut')}</span>
        </DropdownMenuItem>
      </DropdownMenuContent>
    </DropdownMenu>
  )
}
