import { useControl } from './control'

// Discovery includes actions delegated for *any* scope. An Antigravity
// grant must not enable a Codex credential form, or vice versa.
export function useAccess(app: string) {
  const control = useControl()
  const { actions, scopes } = control
  function allowed(id: string, instance = 'default') {
    const action = actions.find(a => a.id === id && a.allowed)
    if (!action) return false
    if (!scopes || scopes.includes(action.permission)) return true
    if (action.app_scoped) return instance === 'default' && scopes.includes(action.permission + ':' + app)
    return action.scoped && scopes.includes([action.permission, app, instance].join(':'))
  }
  return { ...control, allowed }
}
