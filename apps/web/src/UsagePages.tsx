import { ChevronLeft, ChevronRight } from 'lucide-react'

export function Pages({
  offset,
  more,
  onChange,
}: {
  offset: number
  more?: boolean
  onChange: (next: number) => void
}) {
  return more || offset > 0 ? (
    <div className="pages">
      <button
        className="icon-btn"
        disabled={!offset}
        aria-label="上一页"
        onClick={() => onChange(offset - pageSize)}
      >
        <ChevronLeft size={16} />
      </button>
      第 {offset / pageSize + 1} 页
      <button
        className="icon-btn"
        disabled={!more}
        aria-label="下一页"
        onClick={() => onChange(offset + pageSize)}
      >
        <ChevronRight size={16} />
      </button>
    </div>
  ) : null
}

export const pageSize = 15
