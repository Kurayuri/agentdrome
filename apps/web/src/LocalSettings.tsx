import { useContext, useState, type FormEvent } from 'react'
import { useQueryClient } from '@tanstack/react-query'
import { ArrowRight, CalendarClock, MonitorCheck, Settings2, ShieldCheck } from 'lucide-react'
import { useIdentity } from './identity/Identity'
import { deviceId, forgetToken, rememberedToken } from './api'
import { useDashboard, useReadEach } from './dashboard'
import {
  acceptDevice,
  BrowserLogin,
  confirm,
  preview,
  useSessions,
  useSettings,
  type Change,
  type Preview,
  type Schedule,
  type Sessions,
  type Settings,
} from './local'
import { Sync, type Health } from './UsageSync'
import { Delivery } from './Delivery'
import { LedgerBackups } from './LedgerBackups'
import { JobHistory } from './JobHistory'
import { ProbeJobs } from './ProbeJobs'
import { NotificationSettings } from './Notifications'
import { Modal, Notice, Panel, Pending, Table, number, time } from './ui'
import './local.css'

type Edit = { change: (command: Change) => void; busy: boolean }

export function CollectionGuide() {
  const { local, snapshot, actions } = useDashboard()
  const enabled = snapshot.node.id === local.id && actions.some((a) => a.capability.id === 'telemetry.sync')
  const { data } = useSettings(enabled)
  if (!enabled || !data || data.configured || data.overrides?.includes('AGENTDROME_SYNC_SECONDS')) return null
  return (
    <section className="panel local-guide">
      <span className="app-icon">
        <CalendarClock size={19} />
      </span>
      <div className="stack">
        <strong>为 {local.name} 设置用量索引</strong>
        <small>可以只读取本机会话，也可以保留手动同步。联网查询配额需单独开启。</small>
      </div>
      <a className="btn small" href="#settings">
        设置采集 <ArrowRight />
      </a>
    </section>
  )
}

function scheduleLabel(policy: Schedule) {
  if (!policy.usage && !policy.quota) return '仅手动同步'
  const lane = policy.usage ? (policy.quota ? '本机用量和联网配额' : '仅本机用量') : '仅联网配额'
  return lane + ' · 每 ' + number(policy.seconds) + ' 秒'
}

function Effective({ settings }: { settings: Settings }) {
  return (
    <div className="local-effective stack">
      <strong>生效策略 · {settings.paused ? '定时采集已暂停' : scheduleLabel(settings.effective)}</strong>
      {settings.paused && <small>保存的采集策略和已有补传保留。恢复后按上次执行时间和退避期限继续。</small>}
      {settings.overrides.length > 0 && (
        <small>
          运行期间优先使用服务环境变量 {settings.overrides.join('、')}。移除环境变量并重启后使用已保存的设置（
          {scheduleLabel(settings.saved)}）。
        </small>
      )}
    </div>
  )
}

function CollectionForm({ settings, change, busy }: Edit & { settings: Settings }) {
  const { local } = useDashboard()
  function submit(event: FormEvent<HTMLFormElement>) {
    event.preventDefault()
    const data = new FormData(event.currentTarget)
    change({
      action: 'configure',
      revision: settings.revision,
      schedule: { usage: data.has('usage'), quota: data.has('quota'), seconds: Number(data.get('seconds')) },
    })
  }
  return (
    <Panel
      title={settings.configured ? '定时采集' : '配置本机索引'}
      extra={<small>{local.name} · 本机</small>}
    >
      <form className="local-form" onSubmit={submit} key={settings.revision}>
        <Effective settings={settings} />
        <fieldset disabled={busy} className="local-fields">
          <legend>选择服务启动后要定期执行的任务</legend>
          <label className="check-field">
            <input type="checkbox" name="usage" defaultChecked={settings.saved.usage} />
            <span className="stack">
              读取本机会话用量
              <small>采集默认目录和受管目录中的计量信息。会话正文与路径留在本机。</small>
            </span>
          </label>
          <label className="check-field">
            <input type="checkbox" name="quota" defaultChecked={settings.saved.quota} />
            <span className="stack">
              联网查询配额
              <small>默认查询当前原生登录。指定账号和供应商余额需在「用量与配额」单独刷新。</small>
            </span>
          </label>
        </fieldset>
        <div className="local-row">
          <label className="field">
            <span>采集间隔（秒）</span>
            <input
              type="number"
              min="10"
              max="86400"
              name="seconds"
              required
              defaultValue={settings.saved.seconds}
            />
          </label>
          <small>10 至 86,400 秒。两项都关闭时只保留手动同步。</small>
          {(settings.paused || settings.effective.usage || settings.effective.quota) && (
            <button
              className="btn"
              type="button"
              disabled={busy}
              onClick={() =>
                change({ action: 'pause', revision: settings.revision, paused: !settings.paused })
              }
            >
              {settings.paused ? '恢复定时采集' : '暂停定时采集'}
            </button>
          )}
          <button type="submit" className="btn primary" disabled={busy}>
            <Settings2 size={16} />
            预览采集设置
          </button>
        </div>
      </form>
    </Panel>
  )
}

function Devices({ sessions, busy, change }: Edit & { sessions: Sessions }) {
  const { admin } = useIdentity()
  function issue(event: FormEvent<HTMLFormElement>) {
    event.preventDefault()
    const form = new FormData(event.currentTarget)
    change({ action: 'remember', label: String(form.get('label')).trim(), days: Number(form.get('days')) })
  }
  return (
    <Panel title="浏览器登录" extra={<small>{admin ? '管理员' : sessions.current ? '已记住此浏览器' : '临时登录'}</small>}>
      {admin ? (
        <p className="panel-note">当前使用通行密钥登录。请在顶部的「登录与权限」管理密钥。下方仅列出记住的普通浏览器。</p>
      ) : sessions.current ? (
        <p className="panel-note">当前浏览器会在有效期内自动登录。管理其他设备需用本机临时链接重新登录。</p>
      ) : (
        <form className="local-form" onSubmit={issue}>
          <p className="muted">
            临时链接随服务重启失效。只在可信的个人设备上启用自动登录，同一浏览器配置中的其他标签页也能访问控制台。
          </p>
          <div className="local-row">
            <label className="field">
              <span>设备名称</span>
              <input required maxLength={64} name="label" placeholder="例如，工作笔记本" />
            </label>
            <label className="field">
              <span>有效期</span>
              <select name="days" defaultValue="7">
                {[1, 7, 30, 90].map((days) => (
                  <option key={days} value={days}>
                    {days} 天
                  </option>
                ))}
              </select>
            </label>
            <button className="btn" type="submit" disabled={busy}>
              <MonitorCheck size={16} />
              记住此浏览器
            </button>
          </div>
        </form>
      )}
      {sessions.devices.length ? (
        <Table columns={['设备', '授权时间', '到期时间', '操作']}>
          {sessions.devices.map((device) => (
            <tr key={device.id}>
              <td className="wrap">
                <span className="stack">
                  <strong>
                    {device.label}
                    {device.id === sessions.current && ' · 当前设备'}
                  </strong>
                  <small className="mono">{device.id.slice(0, 12)}</small>
                </span>
              </td>
              <td>{time(device.created_at)}</td>
              <td>{time(device.expires_at)}</td>
              <td>
                {!sessions.current || device.id === sessions.current ? (
                  <button
                    className="btn small danger"
                    disabled={busy}
                    onClick={() => change({ action: 'revoke', id: device.id })}
                  >
                    撤销
                  </button>
                ) : (
                  '—'
                )}
              </td>
            </tr>
          ))}
        </Table>
      ) : (
        <p className="panel-note">没有已记住的设备。</p>
      )}
    </Panel>
  )
}

function Review({
  op,
  close,
  apply,
  busy,
}: {
  op: Preview
  close: () => void
  apply: () => void
  busy: boolean
}) {
  const { local } = useDashboard()
  const { result, action } = op
  const settings = action === 'configure' || action === 'pause' ? (result as unknown as Settings) : undefined
  const title = {
    pause: settings?.paused ? '确认暂停采集' : '确认恢复采集',
    configure: '确认采集策略',
    remember: '确认记住浏览器',
    revoke: '确认撤销登录',
  }[action]
  return (
    <Modal title={title} detail={'本机 · ' + local.name + ' · ' + local.id} onClose={close} busy={busy}>
      <div className="modal-body">
        {settings && (
          <>
            <Effective settings={settings} />
            <p>首次开启的任务可立即执行。已有任务保留最近执行记录和退避期限，正在执行的任务仍会完成。</p>
            {settings.effective.quota && (
              <Notice>此策略会定期联网查询配额。默认查询当前原生登录，不会批量刷新指定账号。</Notice>
            )}
            {local.role === 'node' && <p>已配对节点会向原中心补传计量记录。关闭定时采集不清空待传队列。</p>}
          </>
        )}
        {action === 'remember' && (
          <>
            <p>
              允许「{String(result.label)}」在 {String(result.days)} 天内自动登录此地址，包括服务重启后。
            </p>
            <Notice>设备将取得当前控制台的操作权限。任何能使用此浏览器配置的人都可以访问。</Notice>
          </>
        )}
        {action === 'revoke' && (
          <p>撤销「{String(result.label)}」的登录授权。此会话将立即失效，重启后仍需重新登录。</p>
        )}
      </div>
      <footer>
        <button className="btn" disabled={busy} onClick={close}>
          取消
        </button>
        <button className="btn primary" disabled={busy} onClick={apply}>
          <ShieldCheck size={16} />
          确认执行
        </button>
      </footer>
    </Modal>
  )
}

function LocalControls() {
  const { admin } = useIdentity()
  const { api, local, openManagement } = useDashboard()
  const changeLogin = useContext(BrowserLogin)
  const settings = useSettings()
  const sessions = useSessions()
  const client = useQueryClient()
  const health = useReadEach<Health>('telemetry.health', 'default')
  const [proposal, setProposal] = useState<Preview>()
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState('')
  const [success, setSuccess] = useState('')
  async function run(work: () => Promise<void>) {
    if (busy) return
    setBusy(true)
    setSuccess('')
    setError('')
    try {
      await work()
    } catch (failure) {
      setError(failure instanceof Error ? failure.message : '请刷新并核对本机状态。')
    } finally {
      setBusy(false)
    }
  }
  function change(command: Change) {
    void run(async () => setProposal(await preview(api, command)))
  }
  function apply() {
    if (!proposal) return
    void run(async () => {
      try {
        const result = await confirm(api, proposal)
        if (proposal.action === 'remember') {
          await acceptDevice(api, result, changeLogin)
        } else if (proposal.action === 'revoke') {
          const proof = rememberedToken()
          if (result.id === sessions.data?.current) changeLogin('')
          else if (result.id === deviceId(proof)) forgetToken(proof)
          setSuccess('已撤销登录授权。')
        } else {
          setSuccess('采集设置已保存。可在下方查看进度，刷新只读取状态。')
        }
      } finally {
        setProposal(undefined)
        void client.invalidateQueries({ queryKey: ['local', local.id] })
        void client.invalidateQueries({ queryKey: ['read', local.id] })
      }
    })
  }
  return (
    <>
      {error && <Notice>{error}</Notice>}
      {success && (
        <p className="success" role="status">
          {success}
        </p>
      )}
      {settings.error ? (
        <Notice>{settings.error.message}</Notice>
      ) : settings.data ? (
        admin || settings.data.managed ? (
          <section className="panel" aria-label="采集设置">
            <div className="local-form">
              <Effective settings={settings.data} />
              {openManagement ? <button className="btn small" onClick={() => openManagement('collection')}>调整采集计划</button>
                : <span>请以管理员身份登录后在管理中心调整采集计划。</span>}
            </div>
          </section>
        ) : <CollectionForm settings={settings.data} change={change} busy={busy} />
      ) : (
        <Pending />
      )}
      <Sync app="" health={health} inSettings />
      <JobHistory />
      <ProbeJobs />
      <Delivery />
      <NotificationSettings />
      <LedgerBackups />
      {sessions.error ? (
        <Notice>{sessions.error.message}</Notice>
      ) : sessions.data ? (
        <Devices sessions={sessions.data} change={change} busy={busy} />
      ) : (
        <Pending />
      )}
      {proposal && <Review op={proposal} apply={apply} busy={busy} close={() => setProposal(undefined)} />}
      {admin ? (
        <details className="panel local-service">
          <summary>Linux 后台服务</summary>
          <p>先核对独立管理组件和业务状态，再管理启停、后台运行与自启。</p>
          <button className="btn small" onClick={() => openManagement?.('services')}>管理用户服务</button>
        </details>
      ) : (
        <details className="panel local-service">
          <summary>Linux 后台服务</summary>
          <p>
            在本机终端执行。使用自定义数据目录时，每条命令都需指定同一 <code>--home</code>
            。先停止手动启动的服务。
          </p>
          <pre>
            {[
              'agentdrome service install --apply',
              'agentdrome service start --apply',
              'agentdrome service enable --apply',
              'agentdrome service status',
            ].join('\n')}
          </pre>
          <p>
            默认随用户登录启动。需要开机即运行时，给 enable 加 <code>--linger</code>
            ，这会影响该用户的全部服务。停止、禁用自启和卸载分别使用 stop、disable 和 uninstall，变更时加{' '}
            <code>--apply</code>。卸载保留本机数据。
          </p>
        </details>
      )}
    </>
  )
}

export function LocalSettings() {
  const { local, snapshot, switchTo, openManagement } = useDashboard()
  if (snapshot.node.id === local.id) return <LocalControls />
  return (
    <Notice>
      {openManagement ? <>
        当前正在查看 {snapshot.node.name}。浏览器登录保存在本机。
        <button className="link ml-2" onClick={() => openManagement('collection')}>管理此节点的采集计划</button>
      </> : <>采集设置和浏览器登录只能在对应机器上管理。当前正在查看远程节点 {snapshot.node.name}。</>}
      <button className="link ml-2" onClick={() => switchTo(local)}>
        返回本机 {local.name}
      </button>
    </Notice>
  )
}
