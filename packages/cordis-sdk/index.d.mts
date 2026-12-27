export type Json = null | boolean | number | string | Json[] | { [key: string]: Json }
export type Awaitable<T> = T | Promise<T>
export type Dispose = () => Awaitable<void>
export type EventType = 'service.ready' | 'ledger.updated'
export type ErrorCode = 'invalid_manifest' | 'invalid_inject' | 'invalid_plugin' | 'scope_mismatch'
  | 'capability_mismatch' | 'service_unavailable' | 'undeclared_service' | 'inactive_call'
  | 'service_only' | 'event_unavailable' | 'service_failed' | 'unsupported_effect'

export class PluginError extends Error {
  readonly code: ErrorCode
  constructor(code: ErrorCode)
}

export interface Capability {
  readonly id: string
  readonly version?: 1
  readonly title: string
  readonly description?: string
  readonly effect: 'read'
  readonly visibility?: 'public' | 'local' | 'private'
  readonly resource?: string
  readonly presentation?: string
  readonly input_schema?: Readonly<Record<string, Json>>
  readonly output_schema?: Readonly<Record<string, Json>>
  readonly inject?: readonly string[]
}

export interface Manifest {
  readonly id: string
  readonly name: string
  readonly version: string
  readonly protocol: 1
  readonly description?: string
  readonly apps?: readonly string[]
  readonly instances?: readonly string[]
  readonly requires?: readonly string[]
  readonly permissions?: readonly string[]
  readonly capabilities: readonly Capability[]
  readonly navigation?: readonly {
    version: 1
    id: string
    label: string
    group: string
    group_label?: string
    icon: string
    order: number
    capabilities: readonly string[]
    view?: string
  }[]
}

export interface Call {
  readonly capability: string
  readonly signal: AbortSignal
}

export interface Agentdrome<Id extends string = string, Service extends string = string> {
  readonly plugin: string
  readonly app: string
  readonly instance: string
  readonly generation: string
  readonly mode: 'service' | 'cli'
  readonly events: boolean
  handle<Input extends Json = Json>(id: Id, handler: (input: Input, call: Call) => Awaitable<Json>): void
  call<Output extends Json = Json>(service: Service, input: Json): Promise<Output>
  on<T extends EventType>(type: T, listener: (event: Readonly<{ type: T }>) => Awaitable<void>): Dispose
}

/** The SDK only needs the public, scoped part of a Cordis context. */
export interface Context<Id extends string = string, Service extends string = string> {
  readonly ad: Agentdrome<Id, Service>
  effect(setup: () => void | Dispose, label?: string): Dispose
  effect(setup: () => Promise<void | Dispose>, label?: string): Dispose & PromiseLike<Dispose>
}

// JSON imports widen numeric and string literals. Validate the complete v1
// record in the builder while retaining narrow IDs for inline declarations.
interface Declaration {
  readonly id: string
  readonly protocol: number
  readonly capabilities: readonly { id: string, effect: string, inject?: readonly string[] }[]
  readonly requires?: readonly string[]
}

export function definePlugin<const M extends Declaration>(
  manifest: M,
  setup: (ctx: Context<M['capabilities'][number]['id'], NonNullable<M['requires']>[number]>) =>
    Awaitable<void | Dispose>,
): (ctx: unknown) => Promise<void>
