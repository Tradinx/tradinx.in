/** The file `_headers`, in which the host of the site reads what to send with each file. */

const OWN_ONLY = "connect-src 'self'"

/** The page may ask the API, also when that is on another host. */
export function allowApi(file: string, apiUrl: string): string {
  if (apiUrl === '') return file
  if (!file.includes(OWN_ONLY)) throw new Error(`_headers has no ${OWN_ONLY} to add the API to`)
  return file.replace(OWN_ONLY, `${OWN_ONLY} ${new URL(apiUrl).origin}`)
}

const isFor = (pattern: string, path: string): boolean =>
  pattern.endsWith('*') ? path.startsWith(pattern.slice(0, -1)) : path === pattern

/** What this file says for a path, so that tests run under the same rules. */
export function headersOf(file: string, path: string): Record<string, string> {
  const blocks = file.split(/\n(?=\/)/).map((block) => block.trim().split('\n'))
  const lines = blocks.filter(([pattern = '']) => isFor(pattern, path)).flatMap(([, ...rest]) => rest)
  return Object.fromEntries(lines.map((line) => {
    const [name = '', ...value] = line.split(':')
    return [name.trim(), value.join(':').trim()]
  }))
}
