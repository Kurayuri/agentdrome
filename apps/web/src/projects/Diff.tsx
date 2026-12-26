import { record } from '../contracts'
import './diff.css'

export function isDiff(data: unknown): data is { line: number; removed: string; added: string } {
  return (
    record(data) &&
    typeof data.line === 'number' &&
    Number.isSafeInteger(data.line) &&
    data.line > 0 &&
    typeof data.removed === 'string' &&
    typeof data.added === 'string'
  )
}

export function TextDiff({ value }: { value: unknown }) {
  if (!isDiff(value)) return <span>无法核实差异。</span>
  if (!value.added && !value.removed) return <span>没有正文变化。</span>
  return (
    <section className="project-markdown" aria-label="正文差异">
      <strong>从第 {value.line} 行开始</strong>
      {value.removed && (
        <>
          <span>移除</span>
          <pre className="removed">{value.removed}</pre>
        </>
      )}
      {value.added && (
        <>
          <span>加入</span>
          <pre className="added">{value.added}</pre>
        </>
      )}
    </section>
  )
}
