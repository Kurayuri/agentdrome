import { useState } from 'react'
import { appName,findAction,type Fields } from './contracts'
import { useDashboard,useRead } from './dashboard'
import { DataState, Empty, Modal, Table, number, time } from './ui'
import { Pages, pageSize } from './UsagePages'

type Side={
  id:string;at:number;model:string;provider:string;tier?:string;cost_usd?:string;tokens?:number[]
}
type Pair={
  node:string;app:string;request_id:string;status:string;sessions_count:number;gateway_count:number
  sessions?:Side;gateway?:Side
}
type Report={counts:Record<string,number>;pairs:Pair[];has_more:boolean}
type Evidence={node:string; app:string;id:string;at:number;model:string;requests:number;end?:number}
type Exclusions={items:{reason:string;excluded:Evidence;witness?:Evidence}[];has_more:boolean}

const reasons:Record<string,string>={
  matched:'Token 一致',different:'Token 不同',ambiguous:'标识重复',unmeasured:'缺少计量',
  proxy_match_600s:'旧代理匹配规则（±10 分钟）',higher_priority_overlap:'更高优先级的记录覆盖了该汇总区间',
  covered_by_day:'已包含在日汇总中',unexplained:'需手工核对',
}

function Measurement({data,count}:{data?:Side;count:number}){
  if(!data)return <span>{number(count)} 条，无法唯一关联</span>
  return <span className="stack">
    <strong>{data.model} · {data.tier||'档位未知'}</strong>
    <small>{data.tokens?.map(n=>number(n)).join(' / ')??'未返回计量'}</small>
    <small>{data.cost_usd!=null?'$'+data.cost_usd:'费用未知'} · {time(data.at)}</small>
    <small>{data.id}</small>
  </span>
}

function Proof({row}:{row?:Evidence}){
  return row?<span className="stack">
    <strong>{row.model} · {number(row.requests)} 次</strong>
    <small>{time(row.at)}{row.end!=null?' 至 '+time(row.end):''}</small>
    <small>{row.id}</small>
  </span>:<>—</>
}

type Name=(id:string)=>string
function Comparisons({input,nodeName,change}:{input:Fields&{offset:number};nodeName:Name;change:(n:number)=>void}){
  const query=useRead<Report>('telemetry.reconcile',input)
  const counts=query.data?.counts
  return <DataState query={query}>
    {counts&&<p className="panel-note">
      唯一关联 {number(counts.linked)} 组，标识重复 {number(counts.ambiguous)} 组。
      仅会话 {number(counts.sessions_only)} 组，仅网关 {number(counts.gateway_only)} 组。
      缺少可靠标识的会话 {number(counts.no_session_id)} 条、网关 {number(counts.no_gateway_id)} 条。
      两侧独立统计，Token 依次为输入、输出、缓存读取与写入。
    </p>}
    {query.data?.pairs.length?<Table columns={['节点 / 响应标识','会话','网关','核对结果']}>
      {query.data.pairs.map(row=><tr key={JSON.stringify([row.node,row.app,row.request_id])}>
        <td><span className="stack">
          <strong>{nodeName(row.node)} · {appName(row.app)}</strong>
          <small title={row.request_id}>{row.request_id.slice(9,25)}…</small>
        </span></td>
        <td><Measurement data={row.sessions} count={row.sessions_count}/></td>
        <td><Measurement data={row.gateway} count={row.gateway_count}/></td>
        <td>{reasons[row.status]??row.status}</td>
      </tr>)}
    </Table>:<Empty title="这段时间内没有两侧共有的响应标识"/>}
    <Pages offset={input.offset} more={query.data?.has_more} onChange={change}/>
  </DataState>
}

function Excluded({input,nodeName,change}:{input:Fields&{offset:number};nodeName:Name;change:(n:number)=>void}){
  const query=useRead<Exclusions>('telemetry.exclusions',input)
  return <DataState query={query}>
    <p className="panel-note">下列原始记录仍保存在账本中，已从会话汇总排除。旧代理匹配规则仅用于解释迁入结果。</p>
    {query.data?.items.length?<Table columns={['节点 / 应用','被排除的记录','排除依据','对应记录']}>
      {query.data.items.map(({reason,excluded,witness})=><tr key={JSON.stringify([excluded.node,excluded.app,excluded.id])}>
        <td>{nodeName(excluded.node)} · {appName(excluded.app)}</td>
        <td><Proof row={excluded}/></td>
        <td>{reasons[reason]??reason}</td>
        <td><Proof row={witness}/></td>
      </tr>)}
    </Table>:<Empty title="所选范围暂无被排除的旧账"/>}
    <Pages offset={input.offset} more={query.data?.has_more} onChange={change}/>
  </DataState>
}

export function Reconciliation({filter,canCompare,nodeName,onClose}:{
  filter:Fields;canCompare:boolean;nodeName:Name;onClose:()=>void
}){
  const {actions}=useDashboard()
  const comparison=canCompare && !!findAction(actions,'telemetry.reconcile')
  const excluded=!!findAction(actions,'telemetry.exclusions')
  const [compare,setCompare]=useState(comparison)
  const [offset,setOffset]=useState(0)
  const view={input:{...filter,limit:pageSize,offset},nodeName,change:setOffset}
  return <Modal className="usage-tools" title="核账与排除原因" detail="按当前节点、应用与时间范围核对。单侧的模型、账号等筛选不参与核账。" onClose={onClose}>
    <div className="modal-body">
      {comparison && excluded && <div className="tabs" role="group" aria-label="核账视图">
        <button aria-pressed={compare} onClick={()=>{setCompare(true);setOffset(0)}}>会话与网关</button>
        <button aria-pressed={!compare} onClick={()=>{setCompare(false);setOffset(0)}}>旧账排除原因</button>
      </div>}
      {compare&&comparison?<Comparisons {...view}/>:<Excluded {...view}/>}
    </div>
  </Modal>
}
