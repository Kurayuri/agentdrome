import { ApiError, adminProof, type Api } from '../api'
import { record, type Fields } from '../contracts'

interface Device {
  id: string
  label: string
  created_at: number
  current: boolean
}

export interface AdminProfile {
  name: string
  role: 'admin'
  permissions: string[]
  expires_at: number
  verified_until: number
  devices: Device[]
}

type Ceremony =
  | { action: 'register'; name: string; label: string; bootstrap: string }
  | { action: 'login' }
  | { action: 'add'; label: string }
  | { action: 'reauthenticate' }

const messages: Record<string, string> = {
  invalid_origin: '请从本机 localhost 或部署时指定的 HTTPS 地址登录。',
  invalid_request: '请核对输入内容和通行密钥名称。',
  unauthorized: '引导码或登录已失效，请核对后重试。',
  forbidden: '当前身份无法执行此操作。',
  expired: '验证已过期，请重新开始。',
  conflict: '登记信息已变化或密钥名称重复，请刷新后核对。',
  busy: '正在处理其他验证，请稍后再试。',
  verification_failed: '通行密钥验证失败，请确认选择了正确的设备。',
  reauthentication_required: '请使用当前通行密钥再次验证身份。',
  storage_error: '无法保存本机身份，请检查存储后刷新。',
  not_found: '未找到此通行密钥或验证请求，请刷新后重试。',
  network: '未收到节点响应。请先刷新并核对登记状态，再决定是否重试。',
  invalid_response: '控制台返回的身份信息不完整，请检查服务版本。',
  unsupported: '此浏览器不支持通行密钥登录，请使用支持 WebAuthn 的新版浏览器。',
}

export function identityError(error: unknown): string {
  if (error instanceof ApiError && Object.hasOwn(messages, error.code)) return messages[error.code]
  if (error instanceof DOMException) {
    if (['NotAllowedError', 'AbortError'].includes(error.name)) return '验证已取消或超时，可重新尝试。'
    if (error.name === 'InvalidStateError') return '此设备已登记，请使用其他通行密钥。'
    if (error.name === 'SecurityError') return messages.invalid_origin
  }
  // Browser/provider exceptions and server text may contain credential data.
  return '未完成身份验证，请核对通行密钥和控制台地址。'
}

function invalid(): never {
  throw new ApiError(messages.invalid_response, 'invalid_response')
}

export function registration(data: Fields): boolean {
  if (data.origin !== location.origin || typeof data.registered !== 'boolean') invalid()
  return data.registered
}

function device(value: unknown): value is Device {
  return record(value) && typeof value.id === 'string' && !!value.id &&
    typeof value.label === 'string' && Number.isSafeInteger(value.created_at) && typeof value.current === 'boolean'
}

export function adminProfile(data: Fields): AdminProfile {
  if (!registration(data) || data.authenticated !== true || data.role !== 'admin' ||
      typeof data.name !== 'string' || typeof data.expires_at !== 'number' || !Number.isSafeInteger(data.expires_at) ||
      typeof data.verified_until !== 'number' || !Number.isSafeInteger(data.verified_until) ||
      data.expires_at <= 0 || data.verified_until < 0 || data.verified_until > data.expires_at ||
      !Array.isArray(data.permissions) || !data.permissions.every(x => typeof x === 'string') ||
      !Array.isArray(data.devices) || !data.devices.every(device) ||
      data.devices.filter(item => item.current).length !== 1) invalid()
  // Pick fields explicitly. The proof from a successful login must not become
  // part of the query cache or be exposed to components displaying the profile.
  const { name, role, permissions, expires_at, verified_until, devices } = data
  return {
    name, role, permissions, expires_at, verified_until,
    devices: devices.map(({ id, label, created_at, current }) => ({ id, label, created_at, current })),
  }
}

export function supported() {
  return window.isSecureContext && typeof PublicKeyCredential !== 'undefined' &&
    typeof PublicKeyCredential.parseCreationOptionsFromJSON === 'function' &&
    typeof PublicKeyCredential.parseRequestOptionsFromJSON === 'function' &&
    typeof PublicKeyCredential.prototype.toJSON === 'function'
}

export async function verify(
  api: Api,
  command: Ceremony,
  signal: AbortSignal,
) {
  if (!supported()) throw new ApiError(messages.unsupported, 'unsupported')
  const { challenge_id, publicKey } = await api.identity(command, signal)
  if (typeof challenge_id !== 'string' || !challenge_id || !record(publicKey)) invalid()
  signal.throwIfAborted()
  const create = command.action === 'register' || command.action === 'add'
  const credential = create
    ? await navigator.credentials.create({
        signal,
        publicKey: PublicKeyCredential.parseCreationOptionsFromJSON(publicKey as unknown as PublicKeyCredentialCreationOptionsJSON),
      })
    : await navigator.credentials.get({
        signal,
        publicKey: PublicKeyCredential.parseRequestOptionsFromJSON(publicKey as unknown as PublicKeyCredentialRequestOptionsJSON),
      })
  signal.throwIfAborted()
  if (!(credential instanceof PublicKeyCredential)) invalid()
  const data = await api.identity({ action: 'finish', challenge_id, credential: credential.toJSON() }, signal)
  const profile = adminProfile(data)
  const proof = typeof data.proof === 'string' && adminProof(data.proof) ? data.proof : undefined
  if ((command.action === 'register' || command.action === 'login') && !proof) invalid()
  return { profile, proof }
}
