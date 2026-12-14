"use client"

import Link from "next/link"
import { Card, CardContent } from "@/components/ui/card"
import { Button } from "@/components/ui/button"
import { Plus } from "lucide-react"
import { useTranslations } from "next-intl"

export function WalletOnboarding() {
  const t = useTranslations('wallets.onboarding')

  return (
    <div className="max-w-lg mx-auto mt-16">
      <Card className="border-muted">
        <CardContent className="pt-12 pb-10 px-8">
          <div className="text-center space-y-6">
            <div className="inline-flex items-center justify-center w-16 h-16 bg-accent/10 rounded-full mb-4">
              <Plus className="w-8 h-8 text-accent" />
            </div>

            <h2 className="text-2xl font-bold">
              {t('simple.title')}
            </h2>

            <p className="text-muted-foreground">
              {t('simple.description')}
            </p>

            <div className="pt-4">
              <Link href="/wallets/add">
                <Button
                  size="lg"
                  className="bg-accent hover:bg-accent/90 text-accent-foreground gap-2"
                >
                  <Plus size={20} />
                  {t('simple.button')}
                </Button>
              </Link>
            </div>
          </div>
        </CardContent>
      </Card>
    </div>
  )
}
