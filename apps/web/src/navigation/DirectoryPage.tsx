import { useRead } from '../dashboard'
import type { Account, Provider } from '../Accounts'
import { LocalProxy } from '../LocalProxy'
import { ModelDirectory } from '../ModelDirectory'
import { Callers } from '../callers/Callers'
import { Panel, Notice } from '../ui'

// Direct routes reuse the same controls and read cache as the account page.
// Opening a gateway tool does not query native logins or load unrelated forms.
export default function DirectoryPage({ target }: { target: 'models' | 'proxy' | 'callers' }) {
  const accounts = useRead<{ accounts: Account[] }>('account.list', {}, target !== 'callers')
  const providers = useRead<{ providers: Provider[] }>('provider.list')
  const items = providers.data?.providers ?? []
  const people = accounts.data?.accounts ?? []
  return (
    <>
      {(providers.error || (target !== 'callers' && accounts.error)) &&
        <Notice>目录未完整加载，请核对账号和供应商插件。</Notice>}
      {target === 'callers' ? <Callers items={items} expanded /> : (
        <Panel title={target === 'models' ? '供应商模型' : '代理与路由'}>
          {target === 'models' ? <ModelDirectory items={items} people={people} /> :
            <LocalProxy items={items} people={people} />}
        </Panel>
      )}
    </>
  )
}
