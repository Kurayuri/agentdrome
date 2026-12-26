import { ApiError } from '../api'
import { projectAction, record, type Fields, type Reply, type Request } from '../contracts'
import { matchesPlan, samePlan } from '../callers/policy'
import { safeResult } from '../fields'
import { archiveOperation, validArchive } from '../LedgerBackups'
import { nativeExtension } from '../native/actions'
import { nativeResult, sameSelection } from '../native/commands'
import { syncGuidance } from '../UsageSync'

export const changingCaller = (id: string) => id === 'caller.save' || id === 'caller.revoke'

// A multi-page binding review repeats the original preview until the host
// marks it safe. Only the last approved preview may be confirmed.
export function reviewState({ action: { capability }, fixed }: Request, reply?: Reply) {
  const id = capability.id
  const data = record(reply?.result) ? reply.result : undefined
  const review = id === 'plugin.bind' && record(data?.review) ? data.review : undefined
  const continuing = reply?.status === 'preview' && !!fixed &&
    review?.continuable === true && review.safe === false
  const archive = archiveOperation(id)
  const blocked =
    (projectAction(id) && reply?.status === 'preview' && data?.safe === false) ||
    (!!reply && archive && !validArchive(reply, id)) ||
    (!continuing && review?.safe === false)
  const { status, results } = data ?? {}
  const incomplete = capability.effect !== 'read' && (
    blocked ||
    ['failed', 'partial', 'unsupported', 'unavailable'].includes(String(status)) ||
    (['quota.query', 'provider.probe', 'model.discover'].includes(id) && status !== 'ok') ||
    (id === 'telemetry.quota_refresh' && (
      !Array.isArray(results) || !results.length ||
      results.some((r) => !record(r) || !['ok', 'replayed'].includes(String(r.status)))
    ))
  )
  const guidance = reply?.status === 'ok' && id === 'telemetry.sync' ? syncGuidance(reply.result) : ''
  return { blocked, continuing, guidance, incomplete, status }
}

// Validate the original response before discarding sensitive output. Only
// the redacted copy is kept in the dialog for review and confirmation.
export function checkedReply(
  { action, accountRef }: Request,
  response: Reply,
  input: Fields,
  confirming?: Reply,
): Reply {
  const { capability } = action
  const final = !!confirming || capability.effect === 'read'
  if (final ? response.status !== 'ok' : response.status !== 'preview' || !response.operation_id)
    throw new ApiError('未收到有效的操作回执。', 'invalid_response')
  if (changingCaller(capability.id) && (confirming
    ? !samePlan(response.result, confirming.result)
    : !matchesPlan(response.result, action, input)))
    throw new ApiError('调用方授权与提交的范围或版本不一致。', 'invalid_response')
  const extension = nativeExtension(action)
  if (extension && !sameSelection(action, response.result, input, confirming?.result, accountRef))
    throw new ApiError('适配器回执与所选账号、实例或供应商不一致。', 'invalid_response')
  const result = safeResult(response.result, capability.input_schema, capability.output_schema)
  return {
    ...response,
    result: extension && capability.id !== 'account.login' ? nativeResult(action, result, accountRef) : result,
  }
}
