/** The front page of a public site, with all that a search engine reads. */

import { DESCRIPTION, LICENCE_URL, QUESTIONS, REPO_URL, TITLE } from '../src/about.ts'

const ROOT = '<div id="root"></div>'
const HEAD_END = '</head>'
const APP = '/app'
const PAGES = ['/overview', '/history', '/settings', '/new-setup', '/setups/*', '/terms', '/privacy']

const escaped = (text: string): string =>
  text.replaceAll('&', '&amp;').replaceAll('"', '&quot;').replaceAll('<', '&lt;').replaceAll('>', '&gt;')

/** As data in a page, where `</script>` in a text would end it. */
const data = (value: unknown): string => JSON.stringify(value).replaceAll('<', '\\u003c')

function swapped(page: string, old: RegExp | string, text: string): string {
  const parts = page.split(old)
  if (parts.length !== 2) throw new Error(`The page must have this once: ${old}`)
  return parts.join(text)
}

const facts = (home: string) => ({
  '@context': 'https://schema.org',
  '@graph': [
    {
      '@type': 'WebApplication', name: 'TradinX', url: home, description: DESCRIPTION, applicationCategory: 'FinanceApplication',
      operatingSystem: 'Any', isAccessibleForFree: true, license: LICENCE_URL, sameAs: [REPO_URL], image: `${home}share.png`,
      offers: { '@type': 'Offer', price: '0', priceCurrency: 'INR' },
    },
    { '@type': 'SoftwareSourceCode', name: 'TradinX', codeRepository: REPO_URL, license: LICENCE_URL, programmingLanguage: ['Rust', 'TypeScript'] },
    {
      '@type': 'FAQPage',
      mainEntity: QUESTIONS.map(([name, text]) => ({ '@type': 'Question', name, acceptedAnswer: { '@type': 'Answer', text } })),
    },
  ],
})

/** The files of the build that differ on a public site, by name. `shell` is the built page without anything in it. */
export function publicFiles(shell: string, body: string, siteUrl: string): Record<string, string> {
  const home = new URL('/', siteUrl).href
  const og: [string, string][] = [
    ['og:type', 'website'], ['og:site_name', 'TradinX'], ['og:title', TITLE], ['og:description', DESCRIPTION], ['og:url', home],
    ['og:image', `${home}share.png`], ['og:image:width', '1200'], ['og:image:height', '630'],
  ]
  const head = [
    `<link rel="canonical" href="${escaped(home)}" />`,
    ...og.map(([name, text]) => `<meta property="${name}" content="${escaped(text)}" />`),
    '<meta name="twitter:card" content="summary_large_image" />',
    `<script type="application/ld+json">${data(facts(home))}</script>`,
  ]
  const named = swapped(shell, /<title>.*<\/title>/, `<title>${escaped(TITLE)}</title>`)
  const told = swapped(named, /<meta name="description"[^>]*>/, `<meta name="description" content="${escaped(DESCRIPTION)}" />`)
  return {
    'index.html': swapped(swapped(told, HEAD_END, `${head.join('\n    ')}\n  ${HEAD_END}`), ROOT, `<div id="root">${body}</div>`),
    // All other pages need a login, so nobody can find anything there.
    'app.html': swapped(shell, HEAD_END, `<meta name="robots" content="noindex" />\n  ${HEAD_END}`),
    'robots.txt': `User-agent: *\nAllow: /\n\nSitemap: ${home}sitemap.xml\n`,
    'sitemap.xml': `<?xml version="1.0" encoding="UTF-8"?>\n<urlset xmlns="http://www.sitemaps.org/schemas/sitemap/0.9"><url><loc>${escaped(home)}</loc></url></urlset>\n`,
    _redirects: PAGES.map((path) => `${path} ${APP} 200\n`).join(''),
  }
}
