import { useRef, useState, type FormEvent } from 'react'
import { useQueryClient } from '@tanstack/react-query'
import { Check, CircleCheck, LoaderCircle } from 'lucide-react'
import { scope, type Fields, type Reply, type Request } from './contracts'
import { ApiError } from './api'
import { readFields } from './fields'
import { useDashboard, useRead } from './dashboard'
import { collectors } from './applications'
import type { Account } from './Accounts'
import { accountReferences, compatibleSave } from './native/catalog'
import { DefaultLoginDialog } from './DefaultLogin'
import { LoginReviewDialog } from './native/LoginReview'
import { CallerFields } from './callers/CallerFields'
import { MaintenanceDialog } from './ledger/MaintenanceDialog'
import { maintenanceId } from './ledger/maintenance'
import { Badge, Modal, Notice } from './ui'
import { reviewFilters, type Filter, type Stage } from './proxy/filterPlan'
import { FilterApproval } from './proxy/Filters'
import { ActionFields } from './action/Fields'
import { ActionResult, Result } from './action/Result'
import { checkedReply, reviewState } from './action/review'
import { useActionTarget } from './action/target'

type DialogProps = { request: Request; onClose: () => void }

// Commands and the plugin list must use the same scope and receipt checks
// as local settings, even when the caller supplies fixed values.
export function ActionDialog({ request, onClose }: DialogProps) {
  if (request.loginReview)
    return <LoginReviewDialog request={request} onClose={onClose} />
  if (request.action.capability.id === 'account.verify_default')
    return <DefaultLoginDialog request={request} onClose={onClose} />
  if (request.action.capability.id === 'provider.save' && !request.options?.account_id)
    return <ProviderDialog request={request} onClose={onClose} />
  return request.action.capability.id === maintenanceId ? (
    <MaintenanceDialog action={request.action} onClose={onClose} />
  ) : (
    <CapabilityDialog request={request} onClose={onClose} />
  )
}

// The command palette has no preloaded account choices. Resolve the same
// compatible accounts as the main editor, never accept an arbitrary ID.
function ProviderDialog({ request, onClose }: DialogProps) {
  const { snapshot, local } = useDashboard()
  const accounts = useRead<{ accounts: Account[] }>('account.list', {}, snapshot.node.id === local.id)
  const options = { account_id: accountReferences(accounts.data?.accounts ?? []) }
  return <CapabilityDialog request={{ ...request, options }} onClose={onClose} />
}

function CapabilityDialog({ request: original, onClose }: DialogProps) {
  const { api, local, actions, snapshot: { node } } = useDashboard()
  const client = useQueryClient()
  const { action, options } = original
  const { capability } = action
  const schema = capability.input_schema
  const isLogin = capability.id === 'account.login'
  const isRead = capability.effect === 'read'
  const isAccount = capability.id === 'account.save'
  const isProvider = capability.id === 'provider.save'

  // Never suggest querying a login for a usage-only application when opened
  // from quick actions or the plugin page, which don't supply the sync form.
  const source = collectors(actions, action.app)
  const request = capability.id === 'telemetry.sync' && !original.input
    ? { ...original, input: { usage: true, quota: false }, fixed: original.fixed || (source.usage && !source.nativeQuota) }
    : original
  const { fixed, input } = request

  const [staleAccount, setStaleAccount] = useState(false)
  const [loginAccount, setLoginAccount] = useState<unknown>()
  const [reply, setReply] = useState<Reply>()
  const [processorGrants, setProcessorGrants] = useState<Filter[] | null>([])
  const [approved, setApproved] = useState<Stage[]>([])
  const [error, setError] = useState('')
  const [uncertain, setUncertain] = useState(false)
  const [busy, setBusy] = useState(false)
  const lock = useRef(false)
  const preview = reply?.status === 'preview'
  const done = reply?.status === 'ok'
  const pendingGrant =
    preview && (!processorGrants || processorGrants.some((item) => !approved.includes(item.stage)))
  const { problem, hub, pin, unavailableCaller, reauthorize, checkRevision } =
    useActionTarget(request, done || uncertain, staleAccount)
  const { blocked, continuing, guidance, incomplete, status } = reviewState(request, reply)
  const confirming = preview && !continuing ? reply : undefined
  const title = request.title || capability.title || capability.id
  const detail = [node.name, node.id, scope(action), capability.id].filter(Boolean).join('  /  ')

  if (problem)
    return (
      <Modal title={title} detail={detail} onClose={onClose} busy={busy}>
        <div className="modal-body">
          <Notice>{problem}</Notice>
        </div>
      </Modal>
    )

  function formValues(form: HTMLFormElement) {
    let values: Fields = fixed ? { ...input } : readFields(schema, new FormData(form))
    // readFields supplies [] for absent arrays. Never clear grants or tags
    // while reauthorizing a credential.
    if (reauthorize && input) {
      const { id, name, app, kind, custody } = input
      values = { id, name, app, kind, custody, api_key: values.api_key }
    }
    if (checkRevision && input?.id && input.revision !== undefined) values.if_revision = input.revision
    if ((isAccount || isProvider) && !compatibleSave(schema, values, hub, isProvider ? options?.account_id : undefined))
      throw new Error('当前账号、托管位置或协议不适用于所选应用，请重新选择。')
    return values
  }

  async function submit(event: FormEvent<HTMLFormElement>) {
    event.preventDefault()
    if (lock.current || !node.online || done || uncertain || blocked || unavailableCaller || pendingGrant)
      return
    setBusy(true)
    lock.current = true
    setError('')
    try {
      let response: Reply
      let values: Fields = {}
      if (confirming) response = await api.confirm(node.id, confirming.operation_id)
      else {
        values = formValues(event.currentTarget)
        if (isLogin) setLoginAccount(values.account_id)
        response = pin
          ? await api.invoke(node.id, action, values, { localNode: local.id })
          : await api.invoke(node.id, action, values)
        if (capability.id === 'proxy.configure' && response.status === 'preview')
          setProcessorGrants(reviewFilters(values, response.result, action.app))
      }
      setReply(checkedReply(request, response, values, confirming))
      if (response.status === 'ok' && !isRead) void client.invalidateQueries()
    } catch (cause) {
      if (isAccount && cause instanceof ApiError && cause.code === 'conflict') {
        setStaleAccount(true)
        void client.invalidateQueries()
        return
      }
      const message = cause instanceof Error ? cause.message : '操作失败'
      // A confirmation is single-use. Do not replay after losing the result.
      if (confirming || (cause instanceof ApiError && cause.code === 'invalid_response')) {
        setUncertain(true)
        setError(
          cause instanceof ApiError && ['conflict', 'expired', 'forbidden'].includes(cause.code)
            ? message
            : message + ' 请核对节点状态和操作记录，系统不会自动重试。',
        )
        void client.invalidateQueries()
      } else setError(message)
    } finally {
      lock.current = false
      setBusy(false)
    }
  }

  const label = continuing ? '继续核对' : preview ? '确认执行' : isRead ? '查询' : '预览操作'
  return (
    <Modal title={title} detail={detail} onClose={onClose} busy={busy}>
      <form method="post" onSubmit={submit} autoComplete="off">
        <div className="modal-body">
          {capability.description && <p className="helper">{capability.description}</p>}
          {error && <Notice>{error}</Notice>}
          {!reply && reauthorize && (
            <p className="helper">
              仅补录此账号的密钥，保留当前分组、标签和节点授权。请在预览中核对授权期限。
            </p>
          )}
          {unavailableCaller && <Notice>本机调用方授权已不可用，请关闭窗口并刷新。</Notice>}
          {!reply &&
            !unavailableCaller &&
            (fixed ? (
              isLogin && !input ? (
                <p>获取默认客户端的登录指引。</p>
              ) : (
                <Result value={input} schema={schema} />
              )
            ) : capability.id === 'caller.save' ? (
              <CallerFields app={action.app} initial={input} />
            ) : (
              <ActionFields request={request} hub={hub} reauthorize={reauthorize} />
            ))}
          {preview && !uncertain && (
            <div className="result-heading" role="status">
              <Badge status={capability.effect} />
              {busy && capability.id === 'telemetry.sync'
                ? '正在采集并写入账本，首次同步可能需要几十秒。'
                : continuing
                  ? '正在分段预演，尚未变更绑定。'
                  : blocked || !processorGrants
                    ? '预演未通过，操作已暂停。'
                    : '请核对以下变更，确认后执行。'}
            </div>
          )}
          {preview && !uncertain && !processorGrants && (
            <Notice>无法核对处理阶段与原文访问授权，请取消并在本机代理页面重新预览。</Notice>
          )}
          {preview && !uncertain && !!processorGrants?.length && (
            <FilterApproval items={processorGrants} approved={approved} onChange={setApproved} />
          )}
          {done && incomplete && (
            <Notice>
              {status === 'partial' ? '操作仅部分完成，请查看下方结果。' : '操作未完成，请查看下方结果。'}
            </Notice>
          )}
          {guidance && <Notice>{guidance}</Notice>}
          {done && !incomplete && !guidance && (
            <div className="result-heading success" role="status">
              <CircleCheck size={17} />
              {isRead ? '查询结果' : '操作已完成'}
            </div>
          )}
          {reply && !unavailableCaller && processorGrants && (
            <ActionResult action={action} reply={reply} loginAccount={loginAccount} />
          )}
        </div>
        <footer>
          {!done && !uncertain && (
            <button type="button" className="btn" onClick={onClose} disabled={busy}>
              取消
            </button>
          )}
          {done || uncertain ? (
            <button className="btn primary" type="button" onClick={onClose}>
              关闭窗口
            </button>
          ) : (
            <button
              className="btn primary"
              type="submit"
              disabled={busy || !node.online || !!blocked || unavailableCaller || pendingGrant}
              key={label}
            >
              {busy ? <LoaderCircle className="spin" size={15} /> : preview && <Check size={16} />}
              {label}
            </button>
          )}
        </footer>
      </form>
    </Modal>
  )
}
