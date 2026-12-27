export const amount = (value: unknown): value is string =>
  typeof value === 'string' && /^(0|[1-9]\d{0,20})(\.\d{1,18})?$/.test(value)

// Match the ledger's precision, including sub-cent amounts, without rounding
// estimates or recorded charges to binary floating point.
export function units(value: string) {
  const [whole, fraction = ''] = value.split('.')
  return BigInt(whole + fraction.padEnd(18, '0'))
}
