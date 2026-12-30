/** Sums of decimal strings. Numbers of JavaScript would lose parts of a paisa. */

type Decimal = { digits: bigint; scale: number }

const SHAPE = /^([+-]?)(\d+)(?:\.(\d+))?$/

function read(text: string): Decimal {
  const [, sign, whole, part = ''] = SHAPE.exec(text) ?? []
  if (whole === undefined) throw new Error(`Not a decimal number: ${JSON.stringify(text)}`)
  const digits = BigInt(whole + part)
  return { digits: sign === '-' ? -digits : digits, scale: part.length }
}

function write({ digits, scale }: Decimal): string {
  const sign = digits < 0n ? '-' : ''
  const text = String(digits < 0n ? -digits : digits).padStart(scale + 1, '0')
  const whole = text.slice(0, text.length - scale)
  const part = text.slice(text.length - scale).replace(/0+$/, '')
  return `${sign}${whole}${part ? `.${part}` : ''}`
}

const at = (value: Decimal, scale: number): bigint => value.digits * 10n ** BigInt(scale - value.scale)

export function add(a: string, b: string): string {
  const [x, y] = [read(a), read(b)]
  const scale = Math.max(x.scale, y.scale)
  return write({ digits: at(x, scale) + at(y, scale), scale })
}

export function negate(a: string): string {
  const { digits, scale } = read(a)
  return write({ digits: -digits, scale })
}

export const subtract = (a: string, b: string): string => add(a, negate(b))

export function multiply(a: string, b: string): string {
  const [x, y] = [read(a), read(b)]
  return write({ digits: x.digits * y.digits, scale: x.scale + y.scale })
}

/** The next whole number below. */
export function floor(a: string): bigint {
  const { digits, scale } = read(a)
  const one = 10n ** BigInt(scale)
  const isBetween = digits < 0n && digits % one !== 0n
  return digits / one - (isBetween ? 1n : 0n)
}

export const isAbove = (a: string, b: string): boolean => read(subtract(a, b)).digits > 0n
export const isNegative = (a: string): boolean => read(a).digits < 0n

export function isDecimal(text: string): boolean {
  return SHAPE.test(text)
}
