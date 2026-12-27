import { TextDiff } from './Diff'
import { download, referenceBundle } from './exchange'
import { useEffect, useRef, useState } from 'react'
import { useQuery } from '@tanstack/react-query'
import { appName } from '../contracts'
import { DataState, Notice, Table } from '../ui'
import { labels, type Catalog } from './controller'
import { instruction, reviewedItems, rowKey, scope, validateReview, type Profile } from './combinations'

type Step = ReturnType<typeof reviewedItems>[number]
type Approval = ReturnType<typeof validateReview> & { step: Step }
const states: Record<string, string> = {
  ready: '待核对',
  matched: '已一致',
  blocked: '无法应用',
  manual: '需手动处理',
}

export function Review({
  catalog: c,
  profile,
  global,
  cancel,
}: {
  catalog: Catalog
  profile: Profile
  global: number
  cancel: () => void
}) {
  const path = profile.workspace
  const query = useQuery({
    queryKey: ['project', c.node, c.app, 'projects.plan', path ?? null, profile.revision, global],
    gcTime: 0,
    retry: false,
    enabled: !!c.read('projects.plan'),
    refetchOnWindowFocus: false,
    queryFn: async ({ signal }) =>
      reviewedItems(await c.inspect('projects.plan', scope(path), signal), profile, global),
  })
  const request = useRef<AbortController | undefined>(undefined)
  const [approval, setApproval] = useState<Approval>()
  const [error, setError] = useState('')
  const [selected, setSelected] = useState<string[]>([])
  useEffect(() => () => request.current?.abort(), [])
  const apply = c.write('projects.apply')
  const exportRefs = c.read('projects.export')
  const active = approval && query.data?.includes(approval.step) && !query.isFetching ? approval : undefined
  async function check(step: Step) {
    const op = instruction(step.entry)
    if (!op) return
    request.current?.abort()
    const controller = new AbortController()
    request.current = controller
    setApproval(undefined)
    setError('')
    try {
      const result = await c.inspect(op.id, op.input, controller.signal)
      if (!controller.signal.aborted) setApproval({ ...validateReview(result, step.entry), step })
    } catch (e) {
      if (!controller.signal.aborted) setError(e instanceof Error ? e.message : '核对失败。')
    }
  }
  const chosen = (query.data ?? [])
    .filter(({ entry }) => entry.kind !== 'instance' && selected.includes(rowKey(entry)))
    .map(({ entry }) => entry)
  const include = chosen.map(({ id, kind }) => ({ id, kind }))
  async function save() {
    request.current?.abort()
    const controller = new AbortController()
    request.current = controller
    setError('')
    try {
      const response = await c.inspect('projects.export', { ...scope(path), include }, controller.signal)
      if (!controller.signal.aborted) download(referenceBundle(response, c.app, chosen))
    } catch (e) {
      if (!controller.signal.aborted) setError(e instanceof Error ? e.message : '导出未完成。')
    }
  }
  return (
    <div className="project-edit">
      <div className="project-actions">
        <h3>
          {path || '全局组合'} · 修订 {profile.revision}
        </h3>
        <button className="btn small" onClick={cancel}>
          关闭核对
        </button>
      </div>
      <p className="muted">
        当前工作区决定选用哪些条目。MCP、技能和提示词会改动 {appName(c.app)}{' '}
        的共享配置，其他项目也会受到影响。供应商和实例需在账号页单独处理。
      </p>
      <DataState
        query={{ ...query, supported: !!c.read('projects.plan') }}
        empty={!query.data?.length ? '当前组合没有条目' : undefined}
      >
        <Table columns={['条目与来源', '目标', '核对结果', '操作']}>
          {query.data?.map((step) => {
            const { entry, source, status, message } = step
            const op = instruction(entry)
            const key = rowKey(entry)
            return (
              <tr key={key}>
                <td>
                  <span className="stack">
                    <strong>
                      {labels[entry.kind]} · {entry.id}
                    </strong>
                    <small>
                      {source === 'global' ? '全局' : '项目'} · 修订 {entry.revision}
                    </small>
                  </span>
                </td>
                <td>{op ? (entry.enabled ? '启用' : '停用') : '仅引用'}</td>
                <td>
                  <span className="stack">
                    <span>{Object.hasOwn(states, status) ? states[status] : '待确认'}</span>
                    {message && <small>{message}</small>}
                  </span>
                </td>
                <td>
                  <div className="project-actions">
                    {status === 'ready' && op && c.read(op.id) && (
                      <button type="button" className="btn small" onClick={() => void check(step)}>
                        查看变更
                      </button>
                    )}
                    {status === 'manual' && <a href="#accounts">前往账号页</a>}
                    {exportRefs && entry.kind !== 'instance' && (
                      <label className="check-field">
                        <input
                          type="checkbox"
                          checked={selected.includes(key)}
                          onChange={(e) =>
                            setSelected(
                              e.target.checked ? [...selected, key] : selected.filter((k) => k !== key),
                            )
                          }
                        />
                        导出 {entry.id}
                      </label>
                    )}
                  </div>
                </td>
              </tr>
            )
          })}
        </Table>
        {exportRefs && (
          <div className="project-actions">
            <span className="muted">仅导出勾选的公开引用。不会包含路径、正文或授权。</span>
            <button
              className="btn small"
              disabled={!include.length || include.length > 32}
              onClick={() => void save()}
            >
              导出引用（{include.length}）
            </button>
          </div>
        )}
        {error && <Notice>{error}</Notice>}
        {active && (
          <section aria-label="单项差异">
            <h3>
              核对 {active.step.entry.id} · {active.step.entry.enabled ? '启用' : '停用'}
            </h3>
            {active.details ? (
              <pre className="project-diff">
                {JSON.stringify({ 之前: active.details.before, 之后: active.details.after }, null, 2)}
              </pre>
            ) : (
              <>
                <p>{active.file}</p>
                <TextDiff value={active.diff} />
              </>
            )}
            <div className="project-actions">
              <button className="btn small" onClick={() => setApproval(undefined)}>
                收起差异
              </button>
              <button
                className="btn small primary"
                disabled={!apply}
                onClick={() => {
                  const {
                    entry: { kind, id },
                    expect,
                  } = active.step
                  c.open(
                    apply,
                    { ...scope(path), kind, id, expect, review: active.expect },
                    '应用单项配置 · ' + id,
                  )
                  setApproval(undefined)
                }}
              >
                预览应用这一项
              </button>
            </div>
          </section>
        )}
      </DataState>
    </div>
  )
}
