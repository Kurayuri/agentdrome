import type { Action, Audit, Diagnostics, Fields, Reply, Snapshot } from './contracts'
import type { LibraryCommand, LibraryReply } from './reader/protocol'
import { nativeExtension } from './native/actions'
import { projectAction, record } from './contracts'

export const tokenKey = 'agentdrome.token'
export const deviceKey = 'agentdrome.device'

// This is only a transport hint. Administrator status comes from the host,
// after it verifies both the session proof and the matching HttpOnly cookie.
export function adminProof(token: string) {
  return /^admin\.[0-9a-f]{32}\.[0-9a-f]{64}$/.test(token)
}

// A device proof is tied to this origin. It only works alongside the
// matching HttpOnly cookie issued after a confirmed opt-in.
export function deviceId(token: string) {
  return /^device\.([0-9a-f]{32})\.[0-9a-f]{64}$/.exec(token)?.[1]
}

export function rememberedToken() {
  try {
    const proof = localStorage.getItem(deviceKey) ?? ''
    return deviceId(proof) ? proof : ''
  } catch {
    return ''
  }
}

export function rememberToken(proof: string) {
  if (!deviceId(proof)) throw new Error('设备凭据格式无效。')
  localStorage.setItem(deviceKey, proof)
  if (rememberedToken() !== proof) throw new Error('此浏览器未保存设备凭据。')
  saveToken('')
  memoryToken = undefined
}

export function forgetToken(proof: string) {
  try {
    if (proof && rememberedToken() === proof) localStorage.removeItem(deviceKey)
  } catch {
    // Local storage may have become unavailable since sign-in.
  }
}

// Some private browsing contexts deny access to Web Storage. In that case
// the credential lasts only until this document is closed or reloaded.
let memoryToken: string | undefined

export function storedToken() {
  if (memoryToken !== undefined) return memoryToken
  try {
    return sessionStorage.getItem(tokenKey) || rememberedToken()
  } catch {
    return rememberedToken()
  }
}

export function saveToken(token: string) {
  try {
    if (token) sessionStorage.setItem(tokenKey, token)
    else sessionStorage.removeItem(tokenKey)
    memoryToken = undefined
  } catch {
    memoryToken = token || undefined
  }
}

export function takeToken() {
  const url = new URL(location.href)
  const fragment = new URLSearchParams(url.hash.slice(1))
  // Query strings reach the server. Remove accidental query credentials,
  // never accept them, and consume a fragment before any authenticated fetch.
  if (fragment.has('token') || url.searchParams.has('token') ||
      fragment.has('bootstrap') || url.searchParams.has('bootstrap')) {
    url.searchParams.delete('token')
    url.searchParams.delete('bootstrap')
    if (fragment.has('token') || fragment.has('bootstrap')) url.hash = ''
    history.replaceState(null, '', url)
  }
  // Administrator proofs never travel in links, even in URL fragments.
  const supplied = fragment.get('token')?.trim()
  if (supplied !== undefined && !supplied.startsWith('admin.')) saveToken(supplied)
  return storedToken()
}

export class ApiError extends Error {
  constructor(
    message: string,
    readonly code: string,
  ) {
    super(message)
  }
}

const errorLabels: Record<string, string> = {
  offline: '目标节点离线，请检查连接和授权状态。',
  conflict: '目标或绑定已变化，本次操作已取消。请重新预览。',
  expired: '预览已过期或已确认，请核对操作记录。',
  forbidden: '当前连接没有执行此操作的权限。',
  ambiguous: '多个插件提供此能力，请在目标节点选择实现。',
  busy: '节点正忙，请稍后再试。',
  outcome_unknown: '未收到执行结果。',
  reauthentication_required: '请使用当前通行密钥再次验证身份。',
}

export function apiClient(token: string, expire: () => void) {
  async function request<T>(path: string, body?: Fields, signal?: AbortSignal): Promise<T> {
    if (path === 'confirm' && adminProof(token))
      throw new ApiError('请在管理中心重新预演并确认操作。', 'management_required')
    let response: Response
    // Match the CLI. A confirmation can wait for the write lock, then run
    // preview and apply under separate plugin deadlines.
    const confirming = path === 'confirm' || (path === 'library' && body?.action === 'confirm') ||
      (path === 'management' && record(body?.command) && body.command.type === 'confirm')
    const deadline = AbortSignal.timeout(confirming ? 345_000 : 115_000)
    try {
      response = await fetch('/api/v1/' + path, {
        method: body ? 'POST' : 'GET',
        body: body ? JSON.stringify(body) : undefined,
        headers: {
          ...(token ? { Authorization: 'Bearer ' + token } : {}),
          ...(body ? { 'Content-Type': 'application/json' } : {}),
        },
        mode: 'same-origin',
        referrerPolicy: 'no-referrer',
        credentials: ['local', 'library', 'identity'].includes(path) || deviceId(token) || adminProof(token)
          ? 'same-origin' : 'omit',
        keepalive: path === 'identity' && body?.action === 'logout',
        redirect: 'error',
        cache: 'no-store',
        signal: signal ? AbortSignal.any([signal, deadline]) : deadline,
      })
    } catch {
      throw new ApiError(deadline.aborted ? '连接超时' : '无法连接节点，请检查网络和服务状态。', 'network')
    }
    if (response.status === 401) {
      expire()
      throw new ApiError('登录已失效，请重新连接。', 'unauthorized')
    }
    if (path === 'library' && response.status === 403)
      throw new ApiError('本机会话阅读授权已失效。', 'forbidden')
    const data = await response.json().catch(() => null)
    if (!response.ok) {
      const error = data?.error
      throw new ApiError(
        Object.hasOwn(errorLabels, error?.code)
          ? errorLabels[error.code]
          : !['library', 'identity', 'management'].includes(path) && typeof error?.message === 'string'
            ? error.message
            : '请求失败 (' + response.status + ')',
        error?.code ?? 'http',
      )
    }
    if (!record(data)) throw new ApiError('响应格式与控制台不兼容。', 'invalid_response')
    return data as T
  }

  function invoke(
    node: string,
    action: Action,
    input: Fields,
    options?: { signal?: AbortSignal; localNode?: string },
  ) {
    const { app, instance, capability } = action
    if (adminProof(token) && capability.effect !== 'read')
      return Promise.reject(new ApiError('请从管理中心选择目标操作并预演。', 'management_required'))
    if (capability.id.startsWith('session_migration.'))
      return Promise.reject(new ApiError('原生归档仅限本机终端。', 'forbidden'))
    if (capability.id.startsWith('sessions.'))
      return Promise.reject(new ApiError('请通过本机会话阅读器访问。', 'forbidden'))
    // A binding may change while a local form is open. Older peers reject
    // unknown envelope fields, so never forward a local guard.
    const mutation = (capability.effect === 'write' || capability.effect === 'refresh') &&
      (capability.id !== 'telemetry.reprice' || capability.visibility === 'local')
    const expected_plugin =
      node === options?.localNode &&
      action.plugin && !capability.id.startsWith('plugin.') &&
      (mutation ||
        (capability.id === 'account.topology' && capability.effect === 'read') ||
        nativeExtension(action) ||
        (['account.verify_default', 'account.verify', 'account.login'].includes(capability.id) && capability.effect === 'read') ||
        (capability.id === 'simulation.compare' && capability.effect === 'read') ||
        projectAction(capability.id))
        ? action.plugin
        : undefined
    return request<Reply>(
      'invoke',
      { node, capability: capability.id, app: app || undefined, instance, input, expected_plugin },
      options?.signal,
    )
  }
  return {
    identity: (body: Fields, signal?: AbortSignal) => request<Fields>('identity', body, signal),
    management: <T>(body: Fields, signal?: AbortSignal) => request<T>('management', body, signal),
    library: (access: string, command: LibraryCommand, signal: AbortSignal) =>
      request<LibraryReply>('library', { access, ...command }, signal),
    local: (input: Fields, signal?: AbortSignal) => request<Reply>('local', input, signal),
    doctor: (signal?: AbortSignal) => request<Diagnostics>('plugins/doctor', undefined, signal),
    fleet: <T>(signal?: AbortSignal) => request<T>('fleet', undefined, signal),
    snapshot: (node?: string, signal?: AbortSignal) =>
      request<Snapshot>('snapshot' + (node ? '?node=' + encodeURIComponent(node) : ''), undefined, signal),
    audit: (node: string, signal?: AbortSignal) =>
      request<{ entries: Audit[] }>('audit?node=' + encodeURIComponent(node), undefined, signal),
    invoke,
    async read<T>(node: string, action: Action, input: Fields, signal: AbortSignal, localNode?: string) {
      if (action.capability.effect !== 'read') throw new ApiError('此操作必须先预览。', 'preview_required')
      const reply = await invoke(node, action, input, { signal, localNode })
      if (reply.status !== 'ok') throw new ApiError('读取请求需要确认，已停止。', 'unexpected_preview')
      return reply.result as T
    },
    confirm: (node: string, operation_id: string) => request<Reply>('confirm', { node, operation_id }),
  }
}

export type Api = ReturnType<typeof apiClient>
