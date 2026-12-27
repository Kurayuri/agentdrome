import { useState, type DragEvent, type FormEvent } from 'react'
import { ArrowDown, ArrowUp, Eye, EyeOff, GripVertical, Pencil, Plus, RotateCcw, Trash2 } from 'lucide-react'
import { Modal, Notice } from '../ui'
import { plainLabel, type Catalog } from './catalog'
import { custom, emptyLayout, groupTitles, move, remove, rename, reorder, sections, toggle, type Layout } from './layout'
import { Icon } from './Icon'

type Drag = { kind: 'page' | 'group'; id: string }
type Props = {
  catalog: Catalog
  initial: Layout
  close: () => void
  save: (layout: Layout) => boolean
}

export function Editor({ catalog, initial, close, save }: Props) {
  const [original] = useState(initial)
  const stale = original !== initial
  const [draft, edit] = useState(initial)
  const [selected, select] = useState('')
  const [drag, start] = useState<Drag>()
  const [over, highlight] = useState('')
  const [editing, changeName] = useState<{ id?: string; name: string }>()
  const [error, warn] = useState('')
  const groups = groupTitles(sections(catalog, draft))
  const current = groups.find(g => g.id === selected) ?? groups[0]
  const index = groups.indexOf(current)
  const hiddenIds = new Set(draft.hidden)
  const count = catalog.pages.filter(p => hiddenIds.has(p.id)).length
  function show(group: string) {
    select(group)
    changeName(undefined)
    warn('')
  }
  function submit(e: FormEvent) {
    e.preventDefault()
    if (!editing) return
    const { id, name } = editing
    const value = name.trim()
    if (!plainLabel(value)) return warn('请输入 1 至 32 个可见字符。')
    if (groups.some(g => g.id !== id && g.label === value)) return warn('已有同名分组。')
    if (!id && groups.filter(g => custom(g.id)).length >= 32) return warn('最多可以新建 32 个分组。')
    const key = id ?? 'u/' + crypto.getRandomValues(new Uint32Array(4)).join('-')
    edit(rename(draft, key, value))
    show(key)
  }
  function end() {
    start(undefined)
    highlight('')
  }
  function dragHandle(item: Drag) {
    return {
      draggable: true,
      onDragStart: (e: DragEvent) => {
        e.dataTransfer.setData('text/plain', item.id)
        e.dataTransfer.effectAllowed = 'move'
        start(item)
      },
      onDragEnd: end,
    }
  }
  function dropTarget(group: string, before?: string) {
    const key = before ?? 'group:' + group
    return {
      'data-over': over === key || undefined,
      onDragOver: (e: DragEvent) => {
        if (!drag || (drag.kind === 'group' && before)) return
        e.preventDefault()
        e.stopPropagation()
        e.dataTransfer.dropEffect = 'move'
        highlight(key)
      },
      onDrop: (e: DragEvent) => {
        if (!drag || (drag.kind === 'group' && before)) return
        e.preventDefault()
        e.stopPropagation()
        if (drag.kind === 'page') edit(move(draft, groups, drag.id, group, before))
        else edit(reorder(draft, groups, drag.id, group))
        show(drag.kind === 'page' ? group : drag.id)
        end()
      },
    }
  }
  return (
    <Modal title="整理导航" detail="拖动入口调整顺序，拖到分组名称可跨组移动。隐藏只影响菜单，不改变权限。"
      onClose={close} className="nav-editor">
      <div className="modal-body">
        <div className="nav-organizer">
          <div className="nav-categories">
            <div className="nav-caption"><strong>分组</strong>
              <button className="link" onClick={() => { warn(''); changeName({ name: '' }) }}>
                <Plus size={14} />新建分组
              </button>
            </div>
            <div className="nav-category-list">
              {groups.map(group => (
                <button key={group.id} aria-pressed={group.id === current.id}
                  onClick={() => show(group.id)} {...dragHandle({ kind: 'group', id: group.id })}
                  {...dropTarget(group.id)}>
                  <GripVertical size={14} /><span>{group.title}</span><small>{group.pages.length}</small>
                </button>
              ))}
            </div>
          </div>
          <div className="nav-members">
            {editing ? (
              <form className="nav-rename" onSubmit={submit}>
                <input aria-label="分组名称" autoFocus placeholder="分组名称" value={editing.name}
                  onChange={e => changeName({ ...editing, name: e.target.value })} />
                <button className="btn small primary" type="submit">{editing.id ? '确定' : '创建'}</button>
                <button className="btn small" type="button" onClick={() => show(current.id)}>取消</button>
              </form>
            ) : (
              <div className="nav-caption">
                <strong>{current.title}</strong>
                <button className="icon-btn" title="上移分组" aria-label="上移分组" disabled={!index}
                  onClick={() => edit(reorder(draft, groups, current.id, groups[index - 1]?.id))}><ArrowUp size={16} /></button>
                <button className="icon-btn" title="下移分组" aria-label="下移分组" disabled={index === groups.length - 1}
                  onClick={() => edit(reorder(draft, groups, current.id, groups[index + 2]?.id))}><ArrowDown size={16} /></button>
                <button className="icon-btn" title="重命名分组" aria-label="重命名分组" onClick={() => {
                  warn(''); changeName({ id: current.id, name: current.label })
                }}><Pencil size={15} /></button>
                {custom(current.id) && <button className="icon-btn" aria-label="删除分组" title="删除分组并将入口放回推荐位置"
                  onClick={() => { edit(remove(draft, current.id, catalog)); show('') }}><Trash2 size={15} /></button>}
              </div>
            )}
            {stale ? <Notice>其他标签页已修改导航，请取消并重新打开以查看最新设置。</Notice>
              : error && <Notice>{error}</Notice>}
            <div className="nav-entries" {...dropTarget(current.id)}>
              {current.pages.map((page, i) => {
                const hidden = hiddenIds.has(page.id)
                const visibility = (hidden ? '显示' : '隐藏') + page.label
                return (
                  <div key={page.id} className="nav-entry" data-hidden={hidden}
                    {...dragHandle({ kind: 'page', id: page.id })} {...dropTarget(current.id, page.id)}>
                    <GripVertical size={15} className="nav-grip" /><Icon name={page.icon} />
                    <span className="nav-entry-name">{page.label}<small>{page.contribution?.plugin ?? '宿主'}</small></span>
                    <select aria-label={page.label + '的分组'} value={current.id} onChange={e => {
                      edit(move(draft, groups, page.id, e.target.value))
                      show(e.target.value)
                    }}>
                      {groups.map(g => <option key={g.id} value={g.id}>{g.title}</option>)}
                    </select>
                    <button className="icon-btn" title="上移" aria-label={'上移' + page.label} disabled={!i}
                      onClick={() => edit(move(draft, groups, page.id, current.id, current.pages[i - 1]?.id))}><ArrowUp size={15} /></button>
                    <button className="icon-btn" title="下移" aria-label={'下移' + page.label} disabled={i === current.pages.length - 1}
                      onClick={() => edit(move(draft, groups, page.id, current.id, current.pages[i + 2]?.id))}><ArrowDown size={15} /></button>
                    <button className="icon-btn" title={visibility} aria-label={visibility} onClick={() => edit(toggle(draft, page.id))}>
                      {hidden ? <EyeOff size={16} /> : <Eye size={16} />}
                    </button>
                  </div>
                )
              })}
              {!current.pages.length && <p className="nav-no-entry">尚无入口。可从其他分组移动到这里，空分组不会显示在菜单中。</p>}
            </div>
          </div>
        </div>
      </div>
      <footer>
        <button className="link" onClick={() => { edit(emptyLayout()); show('') }}><RotateCcw size={14} />恢复默认</button>
        <small className="mr-auto">仅此浏览器和节点 · 已隐藏 {count} 项</small>
        <button className="btn" onClick={close}>取消</button>
        <button className="btn primary" disabled={!!editing || stale} onClick={() => {
          if (save(draft)) close()
          else warn('无法保存导航。请检查浏览器存储设置，或重新打开后再试。')
        }}>保存导航</button>
      </footer>
    </Modal>
  )
}
