import type { Fields, Schema } from '../contracts'

/** A broad provider search cannot stand in for either ownership filter. */
export function supportsProviderScope(input: Fields, properties?: Record<string, Schema>) {
  if (input.provider_ref && input.unbound_provider) return false
  if (input.provider_ref) {
    return Boolean(
      input.node && input.app && properties?.node && properties.app && properties.provider_ref?.type === 'string',
    )
  }
  return !input.unbound_provider || properties?.unbound_provider?.type === 'string'
}
