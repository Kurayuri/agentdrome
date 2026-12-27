import { useState } from 'react'
import { roleName, type Host } from './contracts'
import { useIdentity } from './identity/Identity'
import { Notice } from './ui'

type PairedRole = 'hub' | 'node'

const introduction =
  '两台设备各自在本机终端操作。请先保存步骤，再停止两端的 Agentdrome 服务。确认各自的 AGENTDROME_HOME、运行用户和原服务参数。'

// Instructions remain available after the host is stopped. Never interpolate
// node names, endpoints or identity data into shell commands or downloaded text.
function instructions(role: PairedRole, initialize: boolean) {
  const hub = role === 'hub'
  const peer = hub ? 'node' : 'hub'
  const flags =
    peer + '.public.json --fingerprint "$PEER_FINGERPRINT"' + (hub ? '' : ' --endpoint "$HUB_ENDPOINT"')
  return [
    {
      title: '交换公开身份',
      note: initialize
        ? '单机身份需要先选择新角色。修改前备份完整目录。'
        : '在当前数据目录导出公开身份，已有同名文件时请另选文件名。',
      command:
        (initialize ? 'agentdrome init --role ' + role + '\n' : '') +
        'agentdrome pair export ' +
        role +
        '.public.json',
      after:
        '交换两端刚导出的公开 JSON。通过独立的可信渠道核对对端终端显示的证书指纹。不要发送私有目录、控制台链接或登录文件。',
    },
    {
      title: '预演并核对',
      note:
        '将对端导出时的 fingerprint 设为本机终端变量 PEER_FINGERPRINT。' +
        (hub
          ? ''
          : '将 HUB_ENDPOINT 设为中心的配对地址，例如 wss://192.168.1.10:7841。请换成中心的实际私网地址。'),
      command: 'agentdrome pair review ' + flags,
      after:
        '核对本机与对端 ID、证书指纹、连接方向和配对数量。预演不会建立信任。将本次返回的 plan_sha256 在同一终端设为 PAIR_PLAN。',
    },
    {
      title: '本机确认',
      note: hub
        ? '该节点将获准连接和提交计量。托管账号需要单独分配。'
        : '该中心可以读取和操作本机公开能力，并接收配对后新采集的计量批次。',
      warning: true,
      command: 'agentdrome pair add ' + flags + ' --expect "$PAIR_PLAN"\nagentdrome pair list',
      after: '两台机器各自执行本机的指令。计划发生变化时，请先回到上一步重新核对。',
    },
    {
      title: '验证连接',
      note:
        (hub
          ? '中心先启动。HUB_LISTEN 使用中心的私网地址和配对端口，例如 192.168.1.10:7841。请保留自定义服务参数。'
          : '等中心开始监听后启动本机服务。节点按已确认的地址主动连接中心。') +
        '使用用户服务时，检查单元参数并启动原服务。',
      command: hub ? 'agentdrome serve --peer-listen "$HUB_LISTEN"' : 'agentdrome serve',
      after: '在另一终端设置相同的数据目录，查看对端在线状态。中心的「概览」也会显示最近观测。',
      check: hub ? 'agentdrome nodes\nagentdrome fleet' : 'agentdrome nodes',
    },
  ]
}

export function PairingGuide({ local, paired }: { local: Host; paired: boolean }) {
  const [step, setStep] = useState(0)
  const [selected, setSelected] = useState<PairedRole>('hub')
  const { admin } = useIdentity()
  const standalone = local.role === 'standalone'
  if (admin) {
    return (
      <details className="panel local-service pairing-guide">
        <summary>配对与委托 · {local.name}</summary>
        {standalone ? (
          <p>单机角色不建立设备配对。请在首次部署时分别选择中心及节点角色。</p>
        ) : (
          <p>请切到本机，打开顶部「管理中心」中的「配对与委托」。
            {local.role === 'hub'
              ? '创建短期邀请，在新节点确认后核对它的身份和授权。'
              : paired ? '核对中心身份，选择或撤回允许中心执行的操作。' : '输入中心的邀请码，核对指纹并选择授权范围。'}
          </p>
        )}
      </details>
    )
  }
  const role = local.role === 'standalone' ? selected : local.role
  const steps = instructions(role, standalone)
  const current = steps[step]
  const checklist = [
    'Agentdrome · ' + roleName(role),
    introduction,
    ...steps.map(({ title, note, command, after, check }, i) =>
      [i + 1 + '. ' + title, note, command, after, check].filter(Boolean).join('\n'),
    ),
  ].join('\n\n')
  return (
    <details className="panel local-service pairing-guide">
      <summary>配对向导 · {local.name}</summary>
      {local.role === 'node' && paired ? (
        <p>
          该节点已有中心。每台节点只能配对一个中心。更换前请核对原中心身份、待传批次与账号分配，旧批次不会自动转交新中心。
        </p>
      ) : (
        <>
          <p>{introduction} 此向导不连接设备，也不会修改授权。</p>
          {standalone && (
            <label className="field">
              本机将作为
              <select
                value={selected}
                onChange={(e) => {
                  setSelected(e.target.value === 'hub' ? 'hub' : 'node')
                  setStep(0)
                }}
              >
                <option value="hub">中心，接收节点连接</option>
                <option value="node">节点，主动连接中心</option>
              </select>
            </label>
          )}
          <div className="local-row">
            <strong aria-live="polite">
              {roleName(role)} · {step + 1}/{steps.length} · {current.title}
            </strong>
            <a
              className="link"
              download={'agentdrome-pair-' + role + '.txt'}
              href={'data:text/plain;charset=utf-8,' + encodeURIComponent(checklist)}
            >
              下载本机步骤
            </a>
          </div>
          {current.warning ? <Notice>{current.note}</Notice> : <p>{current.note}</p>}
          <pre>{current.command}</pre>
          <p>{current.after}</p>
          {current.check && <pre>{current.check}</pre>}
          <div className="local-row">
            <button type="button" className="btn small" disabled={!step} onClick={() => setStep(step - 1)}>
              上一步
            </button>
            <button type="button" className="btn small" onClick={() => setStep((step + 1) % steps.length)}>
              {step < steps.length - 1 ? '下一步' : '回到开头'}
            </button>
          </div>
        </>
      )}
    </details>
  )
}
