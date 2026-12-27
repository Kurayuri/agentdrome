import { useState, type FormEvent } from 'react'
import { appName } from './contracts'
import { Modal, Notice } from './ui'
import { instanceHint } from './ledger/usage'
import './usage.css'

type Identity = { node:string; app:string; account_ref:string }
type Mapping = Identity & {alias:string}
const fields={
  model:'模型',provider:'供应商引用',instance:'实例',tier:'服务档位',effort:'推理强度',status:'请求结果',
}
export type UsageFilter = Partial<Record<keyof typeof fields,string>> & {
  account_map?:Mapping[]
  account_alias?:string
}
export type SourceRow = {node:string;app:string;metadata_v2?:{account_ref?:string}}
const key=(m:Identity)=>JSON.stringify([m.node,m.app,m.account_ref])
const valid=(s:string)=>s.trim().length>0 && new TextEncoder().encode(s).length<=256 && !/\p{Cc}/u.test(s)

export function UsageFilters({initial,rows,onApply,onClose,nodeName}:{
  initial:UsageFilter;rows:SourceRow[];onApply:(v:UsageFilter)=>void;onClose:()=>void; nodeName:(id:string)=>string
}){
  const [mappings,setMappings]=useState<Mapping[]>(initial.account_map??[])
  const [selected,setSelected]=useState(initial.account_alias??'')
  const [error,setError]=useState('')
  const choices=new Map<string,Identity>()
  for(const row of rows){
    const ref=row.metadata_v2?.account_ref
    if(ref){
      const identity={node:row.node,app:row.app,account_ref:ref}
      choices.set(key(identity),identity)
    }
  }
  const taken=new Set(mappings.map(key))
  const aliases=new Set(mappings.map(m=>m.alias.trim()).filter(Boolean))
  function submit(e: FormEvent<HTMLFormElement>){
    e.preventDefault()
    const input=new FormData(e.currentTarget)
    const next:UsageFilter={}
    for (const k of Object.keys(fields) as (keyof typeof fields)[]){
      const value=String(input.get(k)??'').trim()
      if(value)next[k]=value
    }
    if(mappings.length){
      const normalized=mappings.map(m=>({node:m.node.trim(),app:m.app.trim(),account_ref:m.account_ref.trim(),alias:m.alias.trim()}))
      if(normalized.some(m=>Object.values(m).some(s=>!valid(s))))return setError('请填写完整的账号映射，每项最长 256 字节。')
      if(new Set(normalized.map(key)).size!==normalized.length)return setError('同一节点、应用下的账号只能指定一个别名。')
      next.account_map=normalized
      if(aliases.has(selected))next.account_alias=selected
    }
    onApply(next)
  }
  function add(value?:Identity){
    setMappings([...mappings,{...(value??{node:'',app:'',account_ref:''}),alias:''}])
  }
  return <Modal className="usage-tools" title="用量筛选与账号映射" detail="筛选同时作用于用量概览、请求记录与本页补价。" onClose={onClose}>
    <form onSubmit={submit}>
      <div className="modal-body">
        <div className="usage-fields">
          {(Object.keys(fields) as (keyof typeof fields)[]).map(k=>
            <label className="field" key={k}>{fields[k]}<input name={k} defaultValue={initial[k]} placeholder="精确匹配" maxLength={256}/></label>)}
        </div>
        <small>{instanceHint}</small>
        <div className="stack">
          <strong>跨机账号映射</strong>
          <small>为已核实属于同一账号的多条引用填写相同别名。映射仅用于本页报表，离开页面后清除，原始账目保持不变。</small>
        </div>
        <div className="flex flex-wrap items-end gap-2">
          <label className="field min-w-0 flex-1">从本页添加
            <select value="" disabled={mappings.length>=256} onChange={e=>{const m=choices.get(e.target.value);if(m)add(m)}}>
              <option value="">{choices.size?'选择账号引用':'本页暂无已知账号'}</option>
              {[...choices].map(([id,m])=><option key={id} value={id} disabled={taken.has(id)}>
                {nodeName(m.node)} · {appName(m.app)} · {m.account_ref}
              </option>)}
            </select>
          </label>
          <button type="button" className="btn" disabled={mappings.length>=256} onClick={()=>add()}>手工添加</button>
        </div>
        {mappings.map((mapping,i)=><div className="usage-map" key={i}>
          {(['node','app','account_ref','alias'] as const).map((k,n)=>
            <label key={k} className="field">{['节点 ID','应用 ID','账号引用','分组别名'][n]}
              <input required value={mapping[k]} maxLength={256} onChange={e=>setMappings(mappings.map((m,j)=>i===j?{...m,[k]:e.target.value}:m))}/>
            </label>)}
          <button type="button" className="link" onClick={()=>setMappings(mappings.filter((_,j)=>j!==i))}>移除</button>
        </div>)}
        {!!mappings.length && <label className="field">仅统计指定别名
          <select value={aliases.has(selected)?selected:''} onChange={e=>setSelected(e.target.value)}>
            <option value="">所有账号，含未映射记录</option>
            {[...aliases].map(a=><option key={a} value={a}>{a}</option>)}
          </select>
        </label>}
        {error&&<Notice>{error}</Notice>}
      </div>
      <footer>
        <button type="button" className="btn" onClick={()=>onApply({})}>清空筛选与映射</button>
        <button className="btn primary">应用筛选</button>
      </footer>
    </form>
  </Modal>
}
