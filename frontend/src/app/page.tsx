import LandingPage from '@/components/landing-page'
import { SelfHostedHome } from '@/components/self-hosted-home'
import { isWebsiteMode } from '@/lib/canary-mode'

export default function HomePage() {
  return isWebsiteMode() ? <LandingPage /> : <SelfHostedHome />
}
