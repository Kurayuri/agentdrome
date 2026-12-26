import { Import } from './Import'
import { useState } from 'react'
import { Plus } from 'lucide-react'
import { DataState, Panel, Table, time } from '../ui'
import { labels, useList, type Catalog } from './controller'
import { history, pin, profiles, type Profile } from './combinations'
import { Composer } from './Composer'
import { Review } from './Review'

const states: Record<string, string> = {
  applying: '应用结果待核实',
  applied: '已应用',
  rolling_back: '回退结果待核实',
  rolled_back: '已回退',
  superseded: '已被替换',
  reviewed: '已手动核对',
}

function History({ catalog: c }: { catalog: Catalog }) {
  const query = useList(c, 'projects.history', history)
  const [confirmed, setConfirmed] = useState<string>()
  if (!query.supported) return null
  const rollback = c.write('projects.rollback'),
    review = c.write('projects.review')
  return (
    <Panel label="逐项操作记录" title="逐项操作记录">
      <p className="panel-note">
        回退只影响这一项在客户端的实际配置，不会改动组合。结果未知时先核对文件和原生回执，再关闭记录。
      </p>
      <DataState query={query} empty={!query.data?.length ? '尚无项目操作' : undefined}>
        <Table columns={['工作区', '条目', '最近操作', '处理']}>
          {query.data?.map(({ at, workspace, receipt, item, status, uncertain }) => (
            <tr key={receipt}>
              <td>{workspace || '全局组合'}</td>
              <td>
                {labels[item.kind]} · {item.id}
              </td>
              <td>
                <span className="stack">
                  <span>{Object.hasOwn(states, status) ? states[status] : '待确认'}</span>
                  <small>{time(at)}</small>
                </span>
              </td>
              <td>
                {uncertain && review ? (
                  <div className="project-actions">
                    <label className="check-field">
                      <input
                        type="checkbox"
                        checked={confirmed === receipt}
                        onChange={(e) => setConfirmed(e.target.checked ? receipt : undefined)}
                      />
                      已核对配置与回执
                    </label>
                    <button
                      type="button"
                      className="btn small"
                      disabled={confirmed !== receipt}
                      onClick={() => {
                        c.open(review, { receipt, reviewed: true })
                        setConfirmed(undefined)
                      }}
                    >
                      关闭记录
                    </button>
                  </div>
                ) : status === 'applied' && rollback ? (
                  <button
                    className="btn small"
                    onClick={() => c.open(rollback, { receipt }, '回退配置 · ' + item.id)}
                  >
                    回退此项
                  </button>
                ) : (
                  '—'
                )}
              </td>
            </tr>
          ))}
        </Table>
      </DataState>
    </Panel>
  )
}

type Mode = { edit: boolean; merge?: boolean; profile: Profile; global: number }
export function Profiles({ catalog: c }: { catalog: Catalog }) {
  const query = useList(c, 'projects.list', profiles)
  const global = query.data?.global ?? 0
  const [mode, setMode] = useState<Mode>()
  const edit = c.write('projects.save'),
    remove = c.write('projects.remove'),
    receive = c.write('projects.import')
  const ready = query.supported && query.data && !query.error
  function create(workspace?: string, merge = false) {
    setMode({
      edit: true,
      merge,
      global,
      profile: { workspace, inherit: workspace !== undefined, revision: 0, changed: false, items: [] },
    })
  }
  function cancel() {
    setMode(undefined)
  }
  return (
    <>
      <Panel
        label="工作区组合"
        title="工作区组合"
        extra={
          ready &&
          !mode && (
            <div className="project-actions">
              {receive && (
                <button className="btn small" onClick={() => create('', true)}>
                  导入引用
                </button>
              )}
              {!global && edit && (
                <button className="btn small" onClick={() => create()}>
                  设置全局组合
                </button>
              )}
              {edit && (
                <button className="btn small primary" onClick={() => create('')}>
                  <Plus size={15} />
                  新建工作区
                </button>
              )}
            </div>
          )
        }
      >
        <p className="panel-note">
          全局组合按应用保存。工作区可以独立配置，也可以继承全局选择并覆盖同名条目。跨机导入时请核对本机对应项和授权。
        </p>
        {mode && ready ? (
          mode.merge ? (
            <Import catalog={c} profile={mode.profile} global={mode.global} cancel={cancel} />
          ) : mode.edit ? (
            <Composer catalog={c} profile={mode.profile} global={mode.global} cancel={cancel} />
          ) : (
            <Review catalog={c} profile={mode.profile} global={mode.global} cancel={cancel} />
          )
        ) : (
          <DataState query={query} empty={!query.data?.profiles.length ? '还没有保存组合' : undefined}>
            <Table columns={['项目路径', '来源', '直接配置', '操作']}>
              {query.data?.profiles.map((row) => (
                <tr key={row.workspace ?? 'global'}>
                  <td>
                    <span className="stack">
                      <strong>{row.workspace || '全局组合'}</strong>
                      <small>{row.changed ? '目录已变化，请先移除并核对路径' : '修订 ' + row.revision}</small>
                    </span>
                  </td>
                  <td>{row.workspace ? (row.inherit ? '继承全局' : '独立设置') : '全局'}</td>
                  <td>{row.items.length} 项</td>
                  <td>
                    <div className="project-actions">
                      {!row.changed && c.read('projects.plan') && (
                        <button
                          className="btn small"
                          onClick={() => setMode({ edit: false, profile: row, global })}
                        >
                          逐项核对
                        </button>
                      )}
                      {!row.changed && edit && (
                        <button
                          className="btn small"
                          onClick={() => setMode({ edit: true, profile: row, global })}
                        >
                          编辑组合
                        </button>
                      )}
                      {!row.changed && receive && (
                        <button
                          className="btn small"
                          onClick={() => setMode({ edit: false, merge: true, profile: row, global })}
                        >
                          合并引用
                        </button>
                      )}
                      {remove && (
                        <button className="btn small" onClick={() => c.open(remove, pin(row, global))}>
                          移除组合
                        </button>
                      )}
                    </div>
                  </td>
                </tr>
              ))}
            </Table>
          </DataState>
        )}
      </Panel>
      <History catalog={c} />
    </>
  )
}
