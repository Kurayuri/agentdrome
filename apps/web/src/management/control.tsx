import { createContext, useContext } from 'react'
import type { Fields, Host } from '../contracts'

export interface Action {
  id: string
  title: string
  version: number
  minimum_host: string
  permission: string
  risk: 'read' | 'change' | 'sensitive_read' | 'privileged'
  scoped: boolean
  app_scoped?: boolean
  local_only: boolean
  allowed: boolean
  cancel: 'preview' | 'none'
}

export interface Operation {
  id: string
  node: string
  action: string
  scope: { app: string; instance: string }
  state: 'preview' | 'cancelled' | 'expired' | 'running' | 'succeeded' | 'failed' | 'unknown'
  created_at: number
  updated_at: number
  expires_at: number
  error?: string
}

export interface Control {
  node: Host
  local: Host
  actions: Action[]
  scopes?: string[]
  epoch: number
  allowed(id: string): boolean
  request<T>(command: Fields, signal?: AbortSignal): Promise<T>
  query<T>(id: string, input?: Fields, signal?: AbortSignal): Promise<T>
  preview(id: string, input: Fields, done?: (result: Fields) => void): Promise<void>
  refresh(): void
}

export const ControlContext = createContext<Control | null>(null)

export function useControl() {
  const value = useContext(ControlContext)
  if (!value) throw new Error('缺少目标节点管理上下文')
  return value
}
