"use client"

import Image from "next/image"
import { Code2, Heart } from "lucide-react"
import { useBlockHeader } from "@/hooks/useBlockHeader"
import { useRelativeTime } from "@/hooks/useRelativeTime"
import { useFormatters } from "@/hooks/useFormatters"
import Link from "next/link"
import { useTranslations } from "next-intl"
import { isWebsiteMode } from "@/lib/canary-mode"

export function AppFooter() {
  const websiteMode = isWebsiteMode()
  const { blockHeader } = useBlockHeader()
  const blockHeaderTime = useRelativeTime(blockHeader?.timestamp)
  const t = useTranslations('footer')
  const tCommon = useTranslations('common')
  const tLanding = useTranslations('landing.footer')
  const { formatNumber } = useFormatters()
  const appVersion = process.env.NEXT_PUBLIC_APP_VERSION

  return (
    <footer className="mt-16 pt-8 border-t border-border">
      <div className="flex items-center justify-between">
        <div className="flex items-center gap-4">
          <Image
            src="/images/canary-in-a-coalmine.svg"
            alt={t('logoAlt')}
            width={48}
            height={48}
            className="h-12 w-12"
          />
          <div>
            <h3 className="text-lg font-bold tracking-wide">{t('appName')}</h3>
            {websiteMode ? (
              <p className="text-muted-foreground text-sm">{tLanding('description')}</p>
            ) : blockHeader ? (
              <p className="text-muted-foreground text-sm">
                {t('blockInfo', { height: formatNumber(blockHeader.height) })}
                {blockHeaderTime && ` • ${blockHeaderTime}`}
              </p>
            ) : (
              <p className="text-muted-foreground text-sm">{tCommon('connectingToNetwork')}</p>
            )}
          </div>
        </div>

        <div className="flex items-center gap-4">
          <Link
            href="/donations"
            className="flex items-center gap-1.5 text-sm text-muted-foreground hover:text-foreground transition-colors"
          >
            <Heart className="h-4 w-4" />
            {t('donations')}
          </Link>
          <a
            href={
              appVersion
                ? `https://github.com/schjonhaug/canary/releases/tag/v${appVersion}`
                : 'https://github.com/schjonhaug/canary'
            }
            target="_blank"
            rel="noopener noreferrer"
            className="flex items-center gap-1.5 text-sm text-muted-foreground hover:text-foreground transition-colors"
          >
            <Code2 className="h-4 w-4" aria-hidden="true" />
            {appVersion ? t('version', { version: appVersion }) : 'GitHub'}
          </a>
        </div>
      </div>
    </footer>
  )
}
