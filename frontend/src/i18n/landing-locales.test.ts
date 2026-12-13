import fs from 'node:fs'
import path from 'node:path'
import { locales } from './config'

function leafPaths(value: unknown, prefix = ''): string[] {
  if (!value || typeof value !== 'object' || Array.isArray(value)) {
    return [prefix]
  }

  return Object.entries(value).flatMap(([key, child]) => leafPaths(child, prefix ? `${prefix}.${key}` : key))
}

function readMessages(locale: string) {
  return JSON.parse(fs.readFileSync(path.join(process.cwd(), 'messages', `${locale}.json`), 'utf8'))
}

describe('locale message parity', () => {
  const english = readMessages('en-US')

  it('keeps identical key sets across all locales', () => {
    const expectedPaths = leafPaths(english).sort()

    for (const locale of locales) {
      const messages = readMessages(locale)
      expect(leafPaths(messages).sort()).toEqual(expectedPaths)
    }
  })

  it('uses localized landing and donation copy instead of English placeholders', () => {
    for (const locale of locales.filter((locale) => locale !== 'en-US')) {
      const messages = readMessages(locale)
      expect(messages.landing.hero.title).not.toBe(english.landing.hero.title)
      expect(messages.donation.title).not.toBe(english.donation.title)
    }
  })
})
