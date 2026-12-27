import { useState } from 'react'
import { useAccess } from '../useAccess'
import { Reading } from './Reading'
import { Migration } from './Migration'

export function Sessions() {
  const { node, allowed } = useAccess('codex')
  const [read, setRead] = useState(allowed('sessions.open'))
  return (
    <section className="grid min-w-0 gap-4" aria-label="会话与迁移">
      <div className="tabs justify-self-start">
        <button aria-pressed={read} onClick={() => setRead(true)}>限时阅读</button>
        <button aria-pressed={!read} onClick={() => setRead(false)}>备份与续跑</button>
      </div>
      {read ? <Reading key={node.id} /> : <Migration key={node.id} />}
    </section>
  )
}
