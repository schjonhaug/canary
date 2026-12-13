# Project Reference

## Project Overview
This is the frontend application for Canary Wallet, a self-hosted Bitcoin wallet monitoring app. The frontend is built with Next.js 16 and React 19, serving either the self-hosted wallet monitoring web app (`NEXT_PUBLIC_CANARY_MODE=self-hosted`) or the public marketing website for `canarybitcoin.com` (`NEXT_PUBLIC_CANARY_MODE=website`).

## Development Commands

### Frontend Development
```bash
# Development server (runs on port 3001)
pnpm dev

# Build for production
NEXT_PUBLIC_CANARY_MODE=self-hosted pnpm build
NEXT_PUBLIC_CANARY_MODE=website pnpm build

# Start production server
pnpm start

# Linting
pnpm lint

# Testing
pnpm test             # Run all tests once
pnpm test:watch       # Run tests in watch mode
pnpm test:csp         # Verify production CSP nonce handoff
```

## Architecture Overview

### Tech Stack
- **Next.js 16** with App Router (React 19)
- **TypeScript 5.9** for type safety
- **Tailwind CSS 4** for styling
- **Radix UI** components with shadcn/ui
- **Jest 30** with Testing Library for unit tests
- **next-intl** for 9-language localization (`en-US`, `nb`, `es-419`, `pt-BR`, `de-DE`, `fr-FR`, `ja`, `da`, `sv`)

### Key Architectural Patterns

#### Context-Based State Management
- **AuthContext** (`src/contexts/auth-context.tsx`): Manages self-hosted admin authentication and HttpOnly cookie sessions (no-op in `website` mode)
- **WalletsContext** (`src/contexts/wallets-context.tsx`): Provides wallet data sharing across wallet-related components

#### API Communication
- **Centralized API client** (`src/lib/api.ts`): Singleton class handling all backend communication using HttpOnly session cookies
- **API proxy route** (`src/app/api/[...slug]/route.ts`): Forwards `/api/*` requests to the Rust backend in `self-hosted` mode, and returns `404` in `website` mode
- **Machine-readable error codes**: Backend returns `error_code` in error responses, mapped to translated strings via `next-intl`

#### Operating Modes (`src/lib/canary-mode.ts`)
- **Self-hosted Mode** (`NEXT_PUBLIC_CANARY_MODE=self-hosted`): Password-protected single-admin wallet monitoring app connected to a local Canary backend and Bitcoin node. `/` redirects to `/wallets` or `/sign-in`.
- **Website Mode** (`NEXT_PUBLIC_CANARY_MODE=website`): Pure marketing site for `canarybitcoin.com` with no backend and no database. Serves `/`, `/donations`, `/donations/thank-you`, `sitemap.xml`, `robots.txt`, and `llms.txt`, and redirects app/legacy routes to `/`.

### Type System (`src/types/index.ts`)
- **Wallet**: Watch-only wallet metadata including balance, contacts, activity, and sync status
- **Contact**: Wallet alert recipients with multi-provider notification methods (`ntfy`, `telegram`, `nostr`, `webhook`)
- **NotificationMethod**: Per-contact delivery channel configuration and privacy content fields
- **Transaction**: Transaction history with RBF/CPFP analysis and notification delivery status

### File Structure Patterns
```
src/
├── app/                    # Next.js App Router pages
│   ├── api/[...slug]/     # Backend API proxy (404 in website mode)
│   ├── donations/         # Donations and thank-you pages
│   ├── sign-in/           # Self-hosted admin sign-in
│   ├── sign-out/          # Self-hosted admin sign-out
│   ├── settings/          # App and notification provider settings
│   └── wallets/           # Wallet management and notification pages
├── components/            # Reusable UI components
│   ├── __tests__/         # Component test files
│   └── ui/                # Base shadcn/ui components
├── contexts/              # React context providers
├── hooks/                 # Custom React hooks
├── i18n/                  # Locale configuration and formatting helpers
├── lib/                   # Shared utilities, mode validation, CSP, and API client
└── types/                 # TypeScript type definitions
```

## Environment Configuration

### Quick Start
Choose your build mode and copy the appropriate configuration:
- **self-hosted mode**: `cp .env.example.self-hosted .env.local`
- **website mode**: `cp .env.example.website .env.local`

### Environment Variables
```bash
# Operating mode (required: 'self-hosted' or 'website')
NEXT_PUBLIC_CANARY_MODE=self-hosted

# Backend API URL (required in self-hosted mode only)
NEXT_PUBLIC_API_URL=http://localhost:3000
```

## Development Workflow

### Adding New Components
1. **Follow naming conventions**: Use kebab-case for component files
2. **Include tests**: Add test file in `__tests__/` directory
3. **Use TypeScript**: Ensure all props and state are properly typed
4. **Follow accessibility**: Use Radix UI components for accessibility compliance
5. **Maintain locale parity**: Keep all 9 `messages/*.json` files in sync
