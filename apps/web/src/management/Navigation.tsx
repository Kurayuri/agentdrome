import { lazy, useEffect, useRef } from 'react'
import { List, RefreshCw } from 'lucide-react'

const Collection = lazy(() => import('./Collection').then(({ Collection }) => ({ default: Collection })))
const History = lazy(() => import('./History').then(({ History }) => ({ default: History })))
const Pairing = lazy(() => import('./pairing/Pairing').then(({ Pairing }) => ({ default: Pairing })))
const Login = lazy(() => import('./login/Login').then(({ Login }) => ({ default: Login })))
const Plugins = lazy(() => import('./plugins/Plugins').then(({ Plugins }) => ({ default: Plugins })))
const Instances = lazy(() => import('./instances/Instances').then(({ Instances }) => ({ default: Instances })))
const Providers = lazy(() => import('./providers/Providers').then(({ Providers }) => ({ default: Providers })))
const Services = lazy(() => import('./services/Services').then(({ Services }) => ({ default: Services })))
const Sessions = lazy(() => import('./sessions/Sessions').then(({ Sessions }) => ({ default: Sessions })))
const Handoff = lazy(() => import('./handoff/Handoff').then(({ Handoff }) => ({ default: Handoff })))
const Refresh = lazy(() => import('./refresh/Refresh').then(({ Refresh }) => ({ default: Refresh })))
const Automation = lazy(() => import('./automation/Automation').then(({ Automation }) => ({ default: Automation })))
const Updates = lazy(() => import('./updates/Updates').then(({ Updates }) => ({ default: Updates })))
const Accounts = lazy(() => import('./catalog/Accounts').then(({ Accounts }) => ({ default: Accounts })))
const Ledger = lazy(() => import('./ledger/Ledger').then(({ Ledger }) => ({ default: Ledger })))
const Projects = lazy(() => import('./catalog/Projects').then(({ Projects }) => ({ default: Projects })))
const Native = lazy(() => import('./catalog/Native').then(({ Native }) => ({ default: Native })))
const Pricing = lazy(() => import('./pricing/Pricing').then(({ Pricing }) => ({ default: Pricing })))

export const panels = {
  collection: ['采集计划', Collection, '数据与任务'],
  refresh: ['用量与配额', Refresh, '数据与任务'],
  automation: ['检测与通知', Automation, '数据与任务'],
  ledger: ['账本与投递', Ledger, '数据与任务'],
  pricing: ['价格与重计价', Pricing, '数据与任务'],
  login: ['官方登录', Login, '账号与开发'],
  accounts: ['账号与分配', Accounts, '账号与开发'],
  native: ['原生客户端', Native, '账号与开发'],
  instances: ['受管实例', Instances, '账号与开发'],
  providers: ['供应商与代理', Providers, '账号与开发'],
  projects: ['项目配置', Projects, '账号与开发'],
  sessions: ['会话与迁移', Sessions, '账号与开发'],
  plugins: ['插件与套件', Plugins, '扩展与运维'],
  handoff: ['状态交接', Handoff, '扩展与运维'],
  pairing: ['配对与委托', Pairing, '扩展与运维'],
  services: ['用户服务', Services, '扩展与运维'],
  updates: ['升级与恢复', Updates, '扩展与运维'],
  history: ['操作记录', History, '扩展与运维'],
} as const

export type Panel = keyof typeof panels

interface Options {
  available: Panel[]
  active: Panel
  choose: (key: Panel) => void
  refresh: () => void
  locked: boolean
  loading: boolean
}

export function Navigation({ available, active, choose, refresh, locked, loading }: Options) {
  const current = useRef<HTMLButtonElement>(null)
  useEffect(() => {
    current.current?.scrollIntoView?.({ block: 'nearest', inline: 'nearest' })
  }, [active])
  const sections = [...new Set(available.map(key => panels[key][2]))]
  return <div className="management-toolbar">
    <label className="management-jump btn small" title="跳转管理功能">
      <List size={16} />
      <select aria-label="跳转管理功能" disabled={locked} value={active} onChange={event => {
        const key = event.target.value as Panel
        if (available.includes(key)) choose(key)
      }}>
        {sections.map(section => (
          <optgroup key={section} label={section}>
            {available.filter(key => panels[key][2] === section).map(key =>
              <option key={key} value={key}>{panels[key][0]}</option>)}
          </optgroup>
        ))}
      </select>
    </label>
    <div className="management-links" role="group" aria-label="管理功能">
      {sections.map(section => (
        <div className="management-section" key={section}>
          <strong>{section}</strong>
          {available.filter(key => panels[key][2] === section).map(key => (
            <button key={key} disabled={locked} aria-pressed={active === key}
              ref={active === key ? current : undefined} onClick={() => choose(key)}>
              {panels[key][0]}
            </button>
          ))}
        </div>
      ))}
    </div>
    <button className="btn small" title="重新核对" aria-label="重新核对" onClick={refresh} disabled={locked || loading}>
      <RefreshCw size={14} /><span>重新核对</span>
    </button>
  </div>
}
