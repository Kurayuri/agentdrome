import { useCallback, useEffect, useMemo, useRef, useState } from 'react'
import { useQuery, useQueryClient } from '@tanstack/react-query'
import { ApiError } from '../api'
import { record, type Fields } from '../contracts'
import { useDashboard } from '../dashboard'
import type { Action, Control } from './control'
import { discoveryOptions, managementRequest } from './discovery'
import { managementError, type Draft } from './review'

const none: Action[] = []
type Status = { message: string; failure?: boolean }

// A package route is mounted only under navigation's active discovery
// observer. It shares the same policy without adding a second polling timer.
export function useController(options: { initial?: Status; observeOnly?: boolean } = {}) {
  const { api, snapshot: { node }, local } = useDashboard()
  const client = useQueryClient()
  const [epoch, update] = useState(0)
  const [draft, setDraft] = useState<Draft>()
  const [status, setStatus] = useState<Status | undefined>(options.initial)
  const pending = useRef(false)
  const [preparing, setPreparing] = useState(false)
  const locked = preparing || !!draft
  const mounted = useRef(true)
  useEffect(() => {
    mounted.current = true
    return () => { mounted.current = false }
  }, [])

  const request = useCallback(async <T,>(command: Fields, signal?: AbortSignal) => {
    const response = await managementRequest<T>(api, node.id, command, signal)
    if (!mounted.current) throw new ApiError('目标节点已变化。', 'identity_mismatch')
    return response
  }, [api, node.id])
  const discovery = useQuery({ ...discoveryOptions(api, node.id), enabled: !options.observeOnly })
  const actions = discovery.data?.actions ?? none
  const scopes = discovery.data?.delegation?.scopes
  const allowed = useCallback((id: string) => actions.some(a => a.id === id && a.allowed), [actions])
  const refresh = useCallback(() => {
    update(old => old + 1)
    for (const key of ['management', 'snapshot', 'audit', 'local', 'fleet', 'read']) {
      void client.invalidateQueries({ queryKey: [key] })
    }
  }, [client])
  const query = useCallback(async <T,>(id: string, input: Fields = {}, signal?: AbortSignal) => {
    if (!allowed(id)) throw new ApiError('当前节点未委托此操作。', 'forbidden')
    return (await request<{ result: T }>({ type: 'query', action: id, input }, signal)).result
  }, [allowed, request])
  const preview = useCallback(async (id: string, input: Fields, done?: Draft['done']) => {
    const action = actions.find(a => a.id === id && a.allowed)
    if (!action) {
      setStatus({ message: '此操作需要目标节点单独委托。', failure: true })
      return
    }
    if (pending.current) return
    pending.current = true
    setPreparing(true)
    setStatus({ message: '正在向目标节点请求预演…' })
    try {
      const data = await request<Draft>({ type: 'preview', action: id, input })
      if (data.operation?.node !== node.id || data.operation?.action !== id ||
        data.operation?.state !== 'preview' || !record(data.review) ||
        typeof data.ticket !== 'string' || !Number.isSafeInteger(data.operation.expires_at))
        throw new ApiError('预演无效。', 'identity_mismatch')
      setStatus(undefined)
      setDraft({ action, done, operation: data.operation, review: data.review, ticket: data.ticket })
    } catch (failure) {
      pending.current = false
      setStatus({ message: managementError(failure), failure: true })
    } finally {
      setPreparing(false)
    }
  }, [actions, node.id, request])
  const context = useMemo<Control>(() => ({
    node, local, actions, scopes, epoch, allowed, request, query, preview, refresh,
  }), [node, local, actions, scopes, epoch, allowed, request, query, preview, refresh])

  function closeReview(message?: string, failure?: boolean) {
    pending.current = false
    setDraft(undefined)
    setStatus(message ? { message, failure } : undefined)
  }
  return { context, discovery, draft, locked, closeReview, status, setStatus }
}
