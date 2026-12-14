import type { NextConfig } from "next";
import createNextIntlPlugin from 'next-intl/plugin';
import { getModeRedirects, parseCanaryMode } from './src/lib/canary-mode';

// Fail the build (and `next dev`/`next start`) early on a missing or unknown mode.
const canaryMode = parseCanaryMode(process.env.NEXT_PUBLIC_CANARY_MODE);

const withNextIntl = createNextIntlPlugin('./src/i18n/request.ts');

// Get build commit: prefer env var (Docker build arg), fallback to git
const { getBuildCommit } = require('./scripts/generate-build-info');
const { version: packageVersion } = require('./package.json');
const buildCommit = process.env.NEXT_PUBLIC_BUILD_COMMIT || getBuildCommit();
const appVersion = process.env.NEXT_PUBLIC_APP_VERSION || packageVersion;

const nextConfig: NextConfig = {
  // Type-check shipped code during builds; Jest runs test fixtures separately.
  typescript: { tsconfigPath: './tsconfig.build.json' },
  // Enable Turbopack (Next.js 16 default)
  turbopack: {},
  // Enable standalone output for Docker deployment
  output: 'standalone',
  // Disable powered by header
  poweredByHeader: false,
  // Keep `next dev` from appending its agent-rules block to the tracked AGENTS.md
  agentRules: false,
  // Suppress specific server errors
  onDemandEntries: {
    // Period (in ms) where the server will keep pages in the buffer
    maxInactiveAge: 25 * 1000,
    // Number of pages that should be kept simultaneously without being disposed
    pagesBufferLength: 5,
  },
  // Disable strict mode to avoid double renders in development
  reactStrictMode: false,
  // Set build commit as environment variable
  env: {
    NEXT_PUBLIC_BUILD_COMMIT: buildCommit || '',
    NEXT_PUBLIC_APP_VERSION: appVersion || '',
  },
  // Configure API routes with appropriate caching headers
  async headers() {
    return [
      {
        source: '/api/:path*',
        headers: [
          {
            key: 'Cache-Control',
            value: 'no-cache, no-transform',
          },
        ],
      },
    ];
  },
  async redirects() {
    return getModeRedirects(canaryMode);
  },
};

export default withNextIntl(nextConfig);
