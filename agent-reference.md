# Project Reference

## Project Overview
Canary Wallet is a self-hosted Bitcoin wallet monitoring service built in Rust that provides REST API endpoints for creating and managing watch-only Bitcoin wallets using BDK (Bitcoin Development Kit). Features include multipath descriptors, Electrum sync, transaction analysis, background sync, multi-language support (9 languages: English, Norwegian, Spanish, Portuguese, German, French, Japanese, Danish, Swedish) for both UI and notifications via ntfy, Nostr DMs, JSON webhooks, and Telegram, optional single-user password authentication, and balance alert notifications.

## Architecture
The backend separates web serving from wallet sync: HTTP handlers read the
metadata database through `AppServices`, while `WalletManager` runs Electrum
syncs in background tasks and publishes transaction and balance alert events
to the notification dispatcher. The frontend polls the API rather than using
server-sent events. See [backend/ARCHITECTURE.md](backend/ARCHITECTURE.md)
for the process layout, data flow, storage and error handling.

The frontend supports two build-time modes via `NEXT_PUBLIC_CANARY_MODE`:
- `self-hosted`: the self-hosted wallet watcher application shipped for Docker, Umbrel, StartOS, and myNode.
- `website`: the public marketing site for `canarybitcoin.com` (frontend-only, no backend or database).

## Development Commands

### Backend (Rust)
Backend commands (running, networks, checks, tests) are in
[backend/agent-reference.md](backend/agent-reference.md#development-commands).

### Frontend (Next.js)
Frontend architecture (App Router, contexts, API layer) is described in
[frontend/agent-reference.md](frontend/agent-reference.md#architecture-overview).

```bash
cd frontend && pnpm dev        # http://localhost:3001
cd frontend && pnpm build
cd frontend && pnpm lint
cd frontend && pnpm test       # Run all tests
cd frontend && pnpm test:watch # Run tests in watch mode
```

### Local Development Scripts
```bash
cd scripts && docker-compose up -d
cd scripts && ./dev.sh reset      # Reset all data
cd scripts && ./dev.sh mine 6     # Mine blocks
cd scripts && ./dev.sh run-tests <wallet_address>
```
See [scripts/README.md](scripts/README.md) for all `dev.sh` commands.

## Project Structure
```
canary/
├── backend/          # Rust service; module map in backend/ARCHITECTURE.md
├── frontend/         # Next.js app with React components
│   ├── messages/       # i18n translation files (en-US.json, nb.json, es-419.json, pt-BR.json, de-DE.json, fr-FR.json, ja.json, da.json, sv.json)
│   ├── src/
│   │   ├── app/        # Next.js App Router (pages, layouts, API proxy route)
│   │   ├── components/ # UI components
│   │   ├── lib/        # Shared utilities (canary-mode.ts, sync-interval.ts, utils.ts, api.ts)
│   │   ├── contexts/   # React contexts (auth-context.tsx, wallets-context.tsx)
│   │   ├── hooks/      # Custom React hooks (useWalletDetail.ts, useRelativeTime.ts)
│   │   ├── i18n/       # Internationalization config (config.ts, request.ts)
│   │   └── types/      # TypeScript type definitions
├── scripts/          # Development scripts and Docker setup
├── AGENTS.md
└── agent-reference.md  # This file
```

## Key Dependencies
- **Backend**: BDK wallet 3 with Electrum, SQLite with r2d2 pooling, Axum web framework, ntfy / Nostr / JSON webhook / Telegram notifications
- **Frontend**: Next.js 16, React 19, Tailwind CSS 4, Radix UI with shadcn/ui components, next-intl for i18n, date-fns for localized dates, JWT authentication support

## API Endpoints

### Authentication
- `POST /api/auth/login` - Sign in to the self-hosted admin account (`foss-user`)
- `POST /api/auth/logout` - Logout current session
- `GET /api/auth/me` - Get current user info
- `PUT /api/auth/user` - Update user display name

### Wallet Management
- `POST /api/wallets` - Create wallet (name + descriptor)
- `GET /api/wallets` - List all wallets with timestamp (returns `WalletsListResponse`)
- `GET /api/wallets/{checksum}` - Get wallet metadata by checksum
- `GET /api/wallets/{checksum}/detail` - Get wallet with transaction events (returns `WalletDetailResponse`)
- `PUT /api/wallets/{checksum}` - Update wallet name
- `DELETE /api/wallets/{checksum}` - Delete wallet

### Contact Management (Wallet-specific)
- `POST /api/wallets/{checksum}/contacts` - Add contact with notification methods (ntfy, Nostr, webhook, Telegram)
- `GET /api/wallets/{checksum}/contacts` - List contacts with notification methods
- `PUT /api/wallets/{checksum}/contacts/{contact_id}` - Update contact with atomic transaction support
- `DELETE /api/wallets/{wallet_checksum}/contacts/{contact_id}` - Remove contact and all notification methods

### Application Config
- `GET /api/config` - Get public application configuration (mempool URL/port, auth requirement)

### Blockchain Data
- `GET /api/block-headers/current` - Get current block header from database

### Balance Alerts
- `POST /api/wallets/{checksum}/balance-alerts` - Create balance alert (threshold_sats + alert_type: above/below/equals)
- `GET /api/wallets/{checksum}/balance-alerts` - List balance alerts for wallet
- `PUT /api/wallets/{checksum}/balance-alerts/{alert_id}` - Update balance alert configuration
- `POST /api/wallets/{checksum}/balance-alerts/{alert_id}/reactivate` - Manually reactivate a fired alert
- `DELETE /api/wallets/{checksum}/balance-alerts/{alert_id}` - Delete balance alert
- **Auto-disable**: Alerts automatically deactivate after firing, requiring manual reactivation
- **Notification Integration**: Balance alerts use existing contact notification system
- **Audit Trail**: Complete history of triggered alerts in `balance_alert_notifications` table

### Notification System
- `GET /api/providers` - List available and configured notification providers
- **Multiple Notification Methods**: Contacts can receive notifications through multiple providers simultaneously (ntfy, Nostr DM, JSON webhook, Telegram)
- **Normalized Database**: Separate tables for contacts and notification methods for extensibility
- Generic notification logs with delivery status tracking for all providers

### Database Health & Integrity (Admin only)
- `GET /api/health/database` - Database health report (pool status, SQLite integrity, FK violations, orphaned records, duplicates)
- `POST /api/admin/database/integrity` - Full integrity check with optional auto-fix cleanup (accepts `{"auto_fix": true}` or empty body)
- **Startup Checks**: Background integrity checks run on application startup and log warnings for any issues found
- **Transactional Cleanup**: Auto-fix deletes orphaned records in correct dependency order within a single transaction

## Configuration

**Configuration templates:**
- **self-hosted app**: Copy `backend/.env.example.self-hosted` → `backend/.env` and `frontend/.env.example.self-hosted` → `frontend/.env.local`
- **marketing website**: Copy `frontend/.env.example.website` → `frontend/.env.local` (no backend required)

Backend environment variables, network defaults and transaction explorer
settings are in [backend/agent-reference.md](backend/agent-reference.md#environment-configuration).

Frontend polling: 60 seconds (configurable via `NEXT_PUBLIC_SYNC_INTERVAL`).

## Key Features

### Authentication
- **Single-user Self-Hosted Auth**: Built-in `foss-user` admin account; password login is optional and enabled when `CANARY_SELF_HOSTED_ADMIN_PASSWORD` is configured
- **JWT Sessions**: HttpOnly cookie-based sessions backed by SQLite

### Wallet Management
- **Deep Scanning & Script Detection**: Detects funds at high address indexes (200+) with fast API responses
- **Async Wallet Creation**: Fast POST responses (~1.5s) with background deep scanning and skeleton UI states
- **Dynamic Address Revelation**: Automatically reveals addresses to maintain 20 unused stop gap
- **Script Type Detection**: Intelligent detection of P2WPKH, P2SH, P2TR, P2PKH from XPUBs
- **Wallet Deletion**: Soft delete with automatic cleanup during sync cycles
- **Transaction Analysis**: RBF/CPFP detection, accurate timestamps with blockchain confirmation tracking
- **Network Isolation**: Separate databases per Bitcoin network
- See [backend/agent-reference.md](backend/agent-reference.md#address-management--deep-scanning) for deep scanning and address revelation details

### Notifications & Alerts
- **Balance Alerts**: User-configurable alerts for above/below/equals threshold monitoring with auto-disable and manual reactivation
- **Plugin-based Notifications**: Extensible provider system supporting ntfy, Nostr DMs, JSON webhooks, and Telegram
- **Multiple Notification Methods**: Each contact can have multiple notification methods simultaneously
- **Multi-language Support**: 9 languages (English, Norwegian, Spanish, Portuguese, German, French, Japanese, Danish, Swedish) with proper Bitcoin amount formatting
- **Notification Tracking**: Delivery status tracking with ✅/❌ UI indicators for all providers

### Security Features
- **Login Rate Limiting**: 5 failed attempts trigger 15-minute account lockout; tracked in `login_attempts` table
- **Machine-readable Error Codes**: `error_code` field in API error responses for frontend i18n translation

### Technical Features
- **Non-blocking Web Architecture**: API handlers avoid wallet mutex locks
- **Dual State Design**: `AppServices` for immediate metadata access, `WalletManager` for sync operations
- **Performance**: Async SQLite with r2d2 connection pooling
- **Normalized Database**: SQL migrations in `backend/migrations/`
- **Environment Configuration**: Provider selection and network config via .env variables
- **Atomic Updates**: Database transactions prevent data loss during modifications

### Internationalization (i18n)
- **9 Supported Languages**: English (US), Norwegian (Bokmål), Spanish (Latin America), Portuguese (Brazil), German, French, Japanese, Danish, Swedish
- **Frontend**: next-intl library with JSON translation files in `frontend/messages/{locale}.json`
- **Backend**: Notification messages translated via rust-i18n in `backend/locales/{locale}.yml`
- **Language Selection**: User preference stored in database and cookie, configurable in Settings page
- **Browser Detection**: Auto-detects browser locale on first visit, falls back to English (US)
- **Localized Dates**: date-fns locales for relative time formatting (e.g., "hace 5 horas" in Spanish)
- **Regional Formatting**: Dates and numbers use the browser's regional variant of the UI language when `Accept-Language` has one (e.g. `en-GB` → day-first dates with English UI), resolved server-side in `src/i18n/format-locale.ts`. Use `useFormatLocale()` / `useFormatters()` for `Intl` formatting and `useLocale()` only for language-based output
- **Translation Pattern**: Components use `useTranslations('namespace')` hook from next-intl

**Locale Code Choices:**
| Code | Language | Rationale |
|------|----------|-----------|
| `en-US` | English (US) | American English spelling and date formats |
| `nb` | Norwegian (Bokmål) | Bokmål is the most common written standard (~85% of Norwegians) |
| `es-419` | Spanish (Latin America) | UN M.49 code for Latin America; uses "ustedes" form, Latin American vocabulary |
| `pt-BR` | Portuguese (Brazil) | Brazilian Portuguese; different spelling and vocabulary from European Portuguese |
| `de-DE` | German | Standard German (Germany) |
| `fr-FR` | French | Standard French (France) |
| `ja` | Japanese | No regional variants needed |
| `da` | Danish | No regional variants needed |
| `sv` | Swedish | No regional variants needed |

**Frontend Translation Structure:**
```
frontend/messages/
├── en-US.json  # English US (source/default)
├── nb.json     # Norwegian Bokmål
├── es-419.json # Spanish (Latin America)
├── pt-BR.json  # Portuguese (Brazil)
├── de-DE.json  # German
├── fr-FR.json  # French
├── ja.json     # Japanese
├── da.json     # Danish
└── sv.json     # Swedish
```

**Adding New Translations:**
1. Add keys to `frontend/messages/en-US.json` first
2. Copy to all other locale files with translated values
3. Use in components: `const t = useTranslations('namespace'); t('key')`
4. For variables: `t('greeting', { name: 'John' })` with `"greeting": "Hello, {name}"`

### Database Schema
See [backend/agent-reference.md](backend/agent-reference.md#database-schema) and [backend/ARCHITECTURE.md](backend/ARCHITECTURE.md#storage).

## Development Workflow
- **Testing**: `./scripts/dev.sh` provides complete Bitcoin regtest environment
- **Docker Environment**: Complete Bitcoin Core + Fulcrum Electrum server for local development

## Testing
- **Frontend**: `pnpm test` — see `frontend/AGENTS.md` for detailed test suite documentation
- **Backend**: see [backend/agent-reference.md](backend/agent-reference.md#testing) and [backend/system_tests/README.md](backend/system_tests/README.md)

## Code Standards
- No commented-out code (use git history)
- Clean, maintainable codebase
- Plugin architecture for extensibility
- Generic database design supporting multiple notification providers
- Proper error handling with user-friendly messages
- Type-safe API contracts between frontend and backend

## Committing code to git

Before committing, run the checks selected by `AGENTS.md` for the changed area.
Use both backend and frontend gates for cross-cutting changes; instruction/prose-only
changes need file and link validation unless runtime behavior, build inputs, or
executable examples are affected. Fix relevant failures and reuse passing results
until later changes or evidence invalidate them. Required CI still gates PR readiness.

Never amend existing commits. Always create new commits for follow-up changes, review feedback fixes, etc. Only amend if explicitly asked to.

---
*Last updated: December 2026*
