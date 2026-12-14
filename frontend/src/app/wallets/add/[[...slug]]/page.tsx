"use client"

import { use } from "react"
import { useRouter } from "next/navigation"
import Link from "next/link"
import { Skeleton } from "@/components/ui/skeleton"
import { useAuth } from "@/contexts/auth-context"
import { useWalletsContext } from "@/contexts/wallets-context"
import { SAMPLE_WALLETS } from "@/components/add-wallet-form"
import { useBlockHeader } from "@/hooks/useBlockHeader"
import { useWalletWizard } from "@/hooks/useWalletWizard"
import { Wallet } from "@/types"
import { useTranslations } from "next-intl"
import { WalletTypeSelector } from "@/components/wallet-wizard/wallet-type-selector"
import { WalletInstructions } from "@/components/wallet-wizard/wallet-instructions"
import { WalletFormStep } from "@/components/wallet-wizard/wallet-form-step"

interface PageProps {
  params: Promise<{ slug?: string[] }>
}

function AddWalletPageContent({ slug }: { slug?: string[] }) {
  const router = useRouter()
  const { isLoading: authLoading } = useAuth()
  const { wallets, isLoading: isLoadingWallets, addWallet } = useWalletsContext()
  const { blockHeader } = useBlockHeader()
  const t = useTranslations('wallets')
  const tNav = useTranslations('nav')

  // Get network for Bacon wallet
  const network = blockHeader?.network ?? 'mainnet'

  // Use wallet wizard hook for step management
  const {
    step,
    selectedWallet,
    isSampleWallet,
    sampleWallet,
    handleNavigateToChoose,
    handleSelectWallet,
    getGuideSteps,
  } = useWalletWizard({ slug, network, t: t as unknown as { raw: (key: string) => unknown } })

  const handleWalletCreated = async (wallet: Wallet) => {
    addWallet?.(wallet)
    router.push('/wallets')
  }

  const sampleWalletNames = SAMPLE_WALLETS.map(sw => sw.name)
  const showSampleWallets = wallets.every(w => sampleWalletNames.includes(w.name))

  // Loading state
  if (authLoading || isLoadingWallets) {
    return (
      <div className="space-y-6">
        <nav className="flex items-center text-2xl text-muted-foreground">
          <Link href="/wallets" className="hover:text-foreground font-semibold">
            {tNav('wallets')}
          </Link>
          <span className="mx-2">/</span>
          <Skeleton className="h-8 w-32" />
        </nav>
        <div className="grid grid-cols-2 sm:grid-cols-3 gap-4 max-w-2xl mx-auto">
          {[...Array(6)].map((_, i) => (
            <Skeleton key={i} className="h-28" />
          ))}
        </div>
      </div>
    )
  }

  // Step 1: Choose your wallet
  if (step === 'choose') {
    return (
      <WalletTypeSelector
        selectedWallet={selectedWallet}
        step={step}
        onNavigateToChoose={handleNavigateToChoose}
        showSampleWallets={showSampleWallets}
        onSelectWallet={handleSelectWallet}
        onWalletCreated={handleWalletCreated}
        wallets={wallets}
        network={network}
        t={t}
        tNav={tNav}
      />
    )
  }

  // Step 2: Show instructions for selected wallet (with form included)
  if (step === 'instructions' && selectedWallet) {
    return (
      <WalletInstructions
        selectedWallet={selectedWallet}
        step={step}
        onNavigateToChoose={handleNavigateToChoose}
        onWalletCreated={handleWalletCreated}
        getGuideSteps={getGuideSteps}
        t={t}
        tNav={tNav}
      />
    )
  }

  // Step 3: Form (either directly or after instructions)
  return (
    <WalletFormStep
      selectedWallet={selectedWallet}
      step={step}
      onNavigateToChoose={handleNavigateToChoose}
      isSampleWallet={isSampleWallet}
      sampleWallet={sampleWallet}
      onWalletCreated={handleWalletCreated}
      t={t}
      tNav={tNav}
    />
  )
}

export default function AddWalletPage({ params }: PageProps) {
  const { slug } = use(params)
  return <AddWalletPageContent slug={slug} />
}
