import { useEffect, useState } from 'react'
import { hashKey } from '@tanstack/react-query'
import { callerAction } from '../callers/policy'
import { findAction, projectAction, type Action, type Request } from '../contracts'
import { useDashboard } from '../dashboard'
import { authorized, nativeExtension } from '../native/actions'
import { compatibleSave, nativeApps } from '../native/catalog'
import { changingCaller } from './review'

// Compare the actual binding and both schemas, ignoring wire key order and
// unrelated snapshot updates such as the latest observation timestamp.
function sameBinding(action: Action, current?: Action) {
  if (!current || current.plugin !== action.plugin || current.app !== action.app) return false
  const previous = action.capability
  const next = current.capability
  return (
    previous.version === next.version &&
    previous.effect === next.effect &&
    previous.visibility === next.visibility &&
    hashKey([previous.input_schema, previous.output_schema]) === hashKey([next.input_schema, next.output_schema])
  )
}

export function useActionTarget(
  { action, input }: Request,
  finished: boolean,
  staleAccount: boolean,
) {
  const { local, actions, snapshot } = useDashboard()
  const { node, supports_expected_plugin } = snapshot
  const { capability, plugin, app, instance } = action
  const { id, input_schema: schema } = capability
  const isLocal = node.id === local.id
  const hub = node.role === 'hub'
  const current = findAction(actions, id, app, instance)
  // Host management operations have no manifest entry or selectable plugin.
  const management = !plugin && id.startsWith('plugin.')
  const changedBinding = management ? !isLocal : !sameBinding(action, current)
  const [origin] = useState({ node: node.id, local: local.id, role: node.role })
  const changedTarget = origin.node !== node.id || origin.local !== local.id || origin.role !== node.role
  const [retired, setRetired] = useState(false)
  useEffect(() => {
    if (changedTarget || changedBinding) setRetired(true)
  }, [changedTarget, changedBinding])

  const project = projectAction(id)
  const extension = nativeExtension(action)
  const account = id === 'account.save'
  const catalog = account || id === 'provider.save'
  const reauthorize = account && !!input?.id && input.kind === 'api_key' && input.status === 'unavailable'
  const checkRevision = isLocal && account && schema.properties?.if_revision?.type === 'integer'
  const revision = input?.revision
  const invalidRevision = checkRevision && (reauthorize || revision !== undefined) &&
    !(typeof revision === 'number' && Number.isSafeInteger(revision) && revision > 0)
  const unavailableCaller = changingCaller(id) && (
    !isLocal || plugin !== 'callers' || !callerAction(actions, app, id.slice('caller.'.length))
  )
  const pin = supports_expected_plugin === true && isLocal && !management &&
    (capability.effect !== 'read' || project || extension || id === 'account.login' || id === 'account.verify')

  let problem: string | undefined
  if (project && (!isLocal || !supports_expected_plugin || capability.visibility !== 'local' || current?.plugin !== plugin))
    problem = '项目操作仅限支持版本核对的本机插件。请关闭窗口并核对节点与绑定。'
  else if (account && (
    staleAccount || !isLocal || !plugin || invalidRevision || current?.plugin !== plugin ||
    capability.visibility !== 'local' || capability.effect !== 'write'
  ))
    problem = '本机账号库已切换或账号资料已变化，请关闭窗口并刷新后核对账号和授权。'
  else if ((catalog && (
    !isLocal || current?.plugin !== plugin || current.capability.effect !== 'write' ||
    current.capability.visibility !== 'local' || !nativeApps(schema).length ||
    (account && input?.id && !compatibleSave(schema, input, hub))
  )) || (extension && !authorized(snapshot, isLocal, actions, action)))
    problem = '无法核对当前应用、协议或本机适配器绑定。请关闭窗口并刷新后重新确认。'
  else if (changedTarget || (!finished && (changedBinding || retired)))
    problem = '目标节点、插件绑定或操作定义已变化。请关闭窗口并重新打开操作。'

  return { problem, hub, pin, unavailableCaller, reauthorize, checkRevision }
}
