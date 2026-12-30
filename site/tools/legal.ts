/** Who runs a site, for its terms and its privacy page. */
export type Legal = {
  company: string
  /** Where questions go. */
  contact: string
  /** The city of the courts. */
  courts: string
  /** Country and provider of the server. */
  server: string
}

/** Null unless all four settings are there: half a page would be wrong, and who runs TradinX alone needs none. */
export function legalOf(env: Record<string, string>): Legal | null {
  const [company = '', contact = '', courts = '', server = ''] =
    ['COMPANY', 'CONTACT', 'COURTS', 'SERVER'].map((name) => env[`VITE_LEGAL_${name}`]?.trim())
  return company && contact && courts && server ? { company, contact, courts, server } : null
}
