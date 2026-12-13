// next/jest loads next.config.ts before jest.setup.js runs, and next.config.ts
// validates NEXT_PUBLIC_CANARY_MODE at import time.
if (!process.env.NEXT_PUBLIC_CANARY_MODE) {
  process.env.NEXT_PUBLIC_CANARY_MODE = 'self-hosted'
}

const nextJest = require('next/jest')

const createJestConfig = nextJest({
  // Provide the path to your Next.js app to load next.config.js and .env files
  dir: './',
})

// Add any custom config to be passed to Jest
const customJestConfig = {
  setupFilesAfterEnv: ['<rootDir>/jest.setup.js'],
  testEnvironment: 'jsdom',
  // Keep a bounded timeout while allowing interaction tests to complete on
  // the single-worker CI runner after the dependency refresh.
  testTimeout: 60000,
  maxWorkers: process.env.CI ? 1 : '50%',
  moduleNameMapper: {
    '^@/(.*)$': '<rootDir>/src/$1',
  },
  modulePathIgnorePatterns: ['<rootDir>/.next/'],
  watchPathIgnorePatterns: ['<rootDir>/.next/'],
}

// createJestConfig is exported this way to ensure that next/jest can load the Next.js config which is async
module.exports = createJestConfig(customJestConfig)
