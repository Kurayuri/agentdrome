import { useState } from 'react'
import type { Fields } from '../../contracts'
import { Pages } from '../../UsagePages'
import { Notice, Pending, Table, number, time } from '../../ui'
import { useControl } from '../control'
import { managementError } from '../review'
import { LedgerReview } from './LedgerReview'
import { useLedger, type List } from './data'

interface Archive {
  name: string
  bytes: number
  modified_at: number
}

export function Archives() {
  const { allowed, preview } = useControl()
  const [offset, page] = useState(0)
  const [name, change] = useState('')
  const [result, show] = useState<{ id: string; review: Fields }>()
  const files = useLedger<List<Archive>>('ledger.backups', { offset })
  const data = files.data
  const submit = (id: string, name: string) => {
    if (!data || files.isFetching || files.error) return
    show(undefined)
    void preview(id, { name, generation: data.generation }, review => {
      if (id === 'ledger.backup') {
        change('')
        page(0)
      }
      show({ id, review })
    })
  }
  return (
    <section className="grid min-w-0 gap-3" aria-label="账本备份与恢复">
      <small>包含所有应用和来源的账本明细、日汇总、配额和去重标记。未加密的文件只保存在目标私有目录，请妥善保管。</small>
      {allowed('ledger.backup') && <form className="flex flex-wrap items-end gap-3"
        onSubmit={event => { event.preventDefault(); submit('ledger.backup', name) }}>
        <label className="field">备份名
          <input required autoComplete="off" maxLength={64} pattern="[A-Za-z0-9_\-]+"
            value={name} onChange={e => change(e.target.value.trim())} placeholder="字母、数字、下划线或连字符" />
        </label>
        <button className="btn primary" disabled={files.isFetching || !!files.error || !/^[A-Za-z0-9_-]{1,64}$/.test(name)}>
          创建完整备份
        </button>
      </form>}
      <small>恢复前校验文件与摘要，只补齐缺失记录。发现冲突将停止整批合并。已清理或压缩的明细不会重新出现。</small>
      {files.error ? <Notice>{managementError(files.error)}</Notice> : !data ? <Pending /> : (
        <>
          {!data.items.length ? <p className="helper">本页没有备份。</p> :
            <Table columns={['备份名', '修改时间', '大小', '恢复']}>
              {data.items.map(file => (
                <tr key={file.name}>
                  <td>{file.name}.jsonl</td><td>{time(file.modified_at)}</td><td>{number(file.bytes)} 字节</td>
                  <td><button className="btn" disabled={files.isFetching || !allowed('ledger.recover')}
                    onClick={() => submit('ledger.recover', file.name)}>预演恢复</button></td>
                </tr>
              ))}
            </Table>}
          <Pages offset={offset} more={data.has_more} onChange={page} />
        </>
      )}
      {result && <section aria-label="备份与恢复回执"><LedgerReview {...result} /></section>}
    </section>
  )
}
