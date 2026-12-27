import { useRef, useState } from 'react'
import { ArrowRight, Search } from 'lucide-react'
import { actionKey, scope, type Action } from '../contracts'
import { useDashboard } from '../dashboard'
import { Empty, Modal, translate } from '../ui'
import { Icon } from './Icon'
import type { Page } from './catalog'
import type { TitledSection } from './layout'

type Choice = { action: Action } | { page: Page; group: string }

function matches(choice: Choice, term: string) {
  const labels = 'page' in choice
    ? [choice.group, choice.page.title, choice.page.label, choice.page.id, choice.page.contribution?.plugin]
    : [choice.action.capability.id, choice.action.capability.title, scope(choice.action), choice.action.plugin]
  const text = labels.join(' ').toLowerCase()
  return term.trim().toLowerCase().split(/\s+/).every(word => text.includes(word))
}

function Result({ choice }: { choice: Choice }) {
  if ('page' in choice) {
    const { page, group } = choice
    return <>
      <Icon name={page.icon} />
      <span className="stack">
        <strong>{page.label}</strong>
        <small>{[group, page.contribution?.plugin].filter(Boolean).join(' · ')}</small>
      </span>
      <ArrowRight size={14} className="ml-auto" aria-hidden />
    </>
  }
  const { action } = choice
  return <>
    <span className="stack">
      <strong>{[scope(action), action.capability.title].filter(Boolean).join(' · ')}</strong>
      <small>{action.capability.id}</small>
    </span>
    <span className="ml-auto muted">{translate(action.capability.effect)}</span>
    <ArrowRight size={14} aria-hidden />
  </>
}

export function Commands({ sections, onClose }: { sections: TitledSection[]; onClose: () => void }) {
  const { actions, launch, snapshot: { node } } = useDashboard()
  const [term, setTerm] = useState('')
  const [index, setIndex] = useState(0)
  const [pages, setPages] = useState(false)
  const input = useRef<HTMLInputElement>(null)
  const list = useRef<HTMLDivElement>(null)
  const choices: Choice[] = pages
    ? sections.flatMap(group => group.pages.map(page => ({ page, group: group.title })))
    : actions.map(action => ({ action }))
  const hits = choices.filter(choice => matches(choice, term))
  const selected = index < hits.length ? index : 0
  function change(query: string, showPages: boolean) {
    setTerm(query)
    setIndex(0)
    setPages(showPages)
    if (list.current) list.current.scrollTop = 0
    input.current?.focus()
  }
  function open(choice: Choice) {
    onClose()
    if ('page' in choice) location.hash = choice.page.id
    else launch({ action: choice.action })
  }
  return (
    <Modal title="快速操作" detail={'目标节点 · ' + node.name} onClose={onClose}>
      <div className="modal-body">
        <div className="tabs justify-self-start" role="group" aria-label="搜索范围">
          <button aria-pressed={!pages} onClick={() => change(term, false)}>操作</button>
          <button aria-pressed={pages} onClick={() => change(term, true)}>页面</button>
        </div>
        <label className="filter expanded">
          <Search size={17} />
          <input
            ref={input}
            type="search"
            autoFocus
            aria-label={pages ? '搜索导航页面' : '搜索可用能力'}
            placeholder={pages ? '按页面、分组或插件 ID 搜索' : '按应用、操作或能力 ID 搜索'}
            value={term}
            onChange={event => change(event.target.value, pages)}
            onKeyDown={event => {
              if (!hits.length || event.nativeEvent.isComposing) return
              if (event.key === 'Enter') {
                event.preventDefault()
                open(hits[selected])
                return
              }
              if (!['ArrowDown', 'ArrowUp'].includes(event.key)) return
              event.preventDefault()
              const next = (selected + (event.key === 'ArrowDown' ? 1 : -1) + hits.length) % hits.length
              setIndex(next)
              list.current?.children[next]?.scrollIntoView?.({ block: 'nearest' })
            }}
          />
        </label>
        <div className="choices" ref={list}>
          {hits.map((choice, i) => (
            <button className={i === selected ? 'selected' : ''}
              key={'page' in choice ? choice.page.id : actionKey(choice.action)} onClick={() => open(choice)}>
              <Result choice={choice} />
            </button>
          ))}
          {!hits.length && <Empty title={pages ? '未找到可见页面' : '未找到可用能力'} />}
        </div>
      </div>
    </Modal>
  )
}
