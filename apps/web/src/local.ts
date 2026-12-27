import { createContext } from 'react'
import { useQuery } from '@tanstack/react-query'
import { apiClient, deviceId, type Api } from './api'
import { record, type Fields } from './contracts'
import { useDashboard } from './dashboard'

export interface Schedule {
  usage: boolean
  quota: boolean
  seconds: number
}

export interface Settings {
  managed?: boolean
  revision: number
  configured: boolean
  paused?: boolean
  saved: Schedule
  effective: Schedule
  overrides: string[]
}

export interface Device {
  id: string
  label: string
  created_at: number
  expires_at: number
}

export interface Sessions {
  current: string | null
  devices: Device[]
}

export type Change =
  | { action: 'pause'; paused: boolean; revision: number }
  | { action: 'configure'; schedule: Schedule; revision: number }
  | { action: 'remember'; label: string; days: number }
  | { action: 'revoke'; id: string }

export interface Preview {
  id: string
  action: Change['action']
  result: Fields
}

export const BrowserLogin = createContext<(proof: string) => void>(() => {
  throw new Error('当前浏览器无法切换登录。')
})

async function read<T>(api: Api, action: string, signal?: AbortSignal): Promise<T> {
  const response = await api.local({ action }, signal)
  if (response.status !== 'ok' || !record(response.result)) throw new Error('本机设置读取失败。')
  return response.result as T
}

export function useSettings(enabled = true) {
  const { api, local } = useDashboard()
  return useQuery({
    queryKey: ['local', local.id, 'collection'],
    queryFn: ({ signal }) => read<Settings>(api, 'collection', signal),
    enabled,
  })
}

export function useSessions() {
  const { api, local } = useDashboard()
  return useQuery({
    queryKey: ['local', local.id, 'sessions'],
    queryFn: ({ signal }) => read<Sessions>(api, 'sessions', signal),
  })
}

export async function preview(api: Api, change: Change): Promise<Preview> {
  const reply = await api.local(change)
  if (reply.status !== 'preview' || !reply.operation_id || !record(reply.result))
    throw new Error('未获得有效的本机设置预览。')
  return { action: change.action, id: reply.operation_id, result: reply.result }
}

export async function confirm(api: Api, op: Preview) {
  const reply = await api.local({ action: 'confirm', operation_id: op.id })
  if (reply.status !== 'ok' || !record(reply.result)) throw new Error('请刷新以核实本机设置。')
  return reply.result
}

async function revoke(api: Api, id: string) {
  return confirm(api, await preview(api, { action: 'revoke', id }))
}

export async function revokeRemembered(proof: string) {
  const id = deviceId(proof)
  if (id)
    await revoke(
      apiClient(proof, () => {}),
      id,
    )
}

// Check that the browser actually accepted the cookie before replacing the
// working temporary login. A storage policy can independently block either half.
export async function acceptDevice(api: Api, issued: Fields, activate: (proof: string) => void) {
  const { device, proof } = issued
  if (
    !record(device) ||
    typeof device.id !== 'string' ||
    typeof proof !== 'string' ||
    deviceId(proof) !== device.id
  )
    throw new Error('设备会话无效，请检查会话列表。')
  try {
    const session = await read<Sessions>(
      apiClient(proof, () => {}),
      'sessions',
    )
    if (session.current !== device.id) throw new Error('设备会话未生效。')
    activate(proof)
  } catch {
    try {
      await revoke(api, device.id)
    } catch {
      throw new Error('浏览器未能记住登录。请查看会话列表并撤销新设备。')
    }
    throw new Error('浏览器未能记住登录，已撤销新会话。请检查 Cookie 与站点存储权限。')
  }
}
