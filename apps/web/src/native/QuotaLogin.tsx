import { useDashboard } from '../dashboard'
import type { QuotaTarget, Sample } from '../quota'
import { LocalCheck } from './LoginReview'
import { identifier } from './commands'
import { localLogin, supportsAccount } from './login'
import { quotaFailure, useRecentFailure } from './quotaReview'

// Only the live, exact local directory can determine the client to check.
// A historical failure alone cannot name a login or authorize a repair.
export function QuotaLogin({ app, target, observation }: {
  app: string
  target: QuotaTarget
  observation?: Sample
}) {
  const dashboard = useDashboard()
  const recent = useRecentFailure(observation?.status === 'auth_expired' ? observation.at : undefined)
  if (
    target.kind !== 'native' || target.capability !== 'quota.native' || target.custody !== 'local' ||
    target.node !== dashboard.local.id || target.app !== app || !target.revision
  ) return null
  const { id, account_ref: account, provider_ref: provider } = target
  const current = id === 'native:current' && account === undefined && provider === undefined &&
    target.account_revision === undefined
  const managed =
    identifier(account) &&
    ((id === 'account:' + account && provider === undefined) ||
     (identifier(provider) && id === 'provider:' + provider))
  if (!current && !managed) return null
  const selected = managed ? { id: account, revision: target.account_revision } : undefined
  const failure = quotaFailure(dashboard, target, observation?.at)
  if (observation) {
    const ref = observation.target_v2
    if (
      target.status !== 'ready' || !target.available ||
      observation.status !== 'auth_expired' || observation.node !== target.node || observation.app !== app ||
      !failure || !recent || !Number.isSafeInteger(observation.at) ||
      ref.id !== id || ref.revision !== target.revision ||
      ref.account_ref !== account || ref.provider_ref !== provider || ref.pool_ref !== target.pool_ref ||
      (current && !ref.pool_ref)
    ) return null
    return <LocalCheck app={app} account={selected} failure={failure} />
  }
  if (target.status !== 'auth_expired' || target.available !== false) return null
  const action = localLogin(dashboard, app)
  return (
    <>
      {failure && <LocalCheck app={app} account={selected} failure={failure} />}
      {action && (current || supportsAccount(action)) && (
        <button
          type="button"
          className="link"
          onClick={() => dashboard.launch({
            action, fixed: true, input: managed ? { account_id: account } : undefined,
          })}
        >
          {current ? '默认登录指引' : '受管登录指引'}
        </button>
      )}
    </>
  )
}
