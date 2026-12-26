import { useState } from 'react'
import { record } from '../contracts'

export const projections = {
  exact: '精确模型名',
  base: '去掉推理强度',
  series: '型号系列',
  family: '模型家族',
  custom: '自定义规则',
}
export const operations = {
  stripEffort: '去掉推理强度',
  stripSuffix: '去掉后缀',
  keepSegments: '保留前几段',
  exact: '精确匹配',
  prefix: '前缀匹配',
  glob: '通配匹配',
}
export type Rule = { kind: keyof typeof operations; appType?: string; pattern?: string; target?: string }
export type Mapping = { id: string; name?: string; hidden?: boolean; order?: number }
export type Display = {
  candidate?: boolean
  view: keyof typeof projections
  rules?: Rule[]
  nodes?: Mapping[]
  models?: Mapping[]
}

const valid = (val: unknown): val is string =>
  typeof val === 'string' &&
  val.trim().length > 0 &&
  !/\p{Cc}/u.test(val) &&
  new TextEncoder().encode(val).length <= 256
export const hasTarget = (kind: Rule['kind']) => kind === 'exact' || kind === 'prefix' || kind === 'glob'

/** Persist only presentation settings explicitly selected in this browser, never a query or row. */
function mappings(items: unknown) {
  if (!Array.isArray(items) || items.length > 256) throw Error('映射最多 256 项。')
  const taken = new Set()
  return items.map((m): Mapping => {
    if (!record(m) || !valid(m.id)) throw Error('映射的标识不能为空且最长 256 字节。')
    const id = m.id.trim()
    if (taken.has(id)) throw Error('同一标识只能映射一次。')
    taken.add(id)
    const map: Mapping = { id }
    if (m.name) {
      if (!valid(m.name)) throw Error('显示名最长 256 字节。')
      map.name = m.name.trim()
    }
    if (m.hidden === true) map.hidden = true
    if (m.order != null) {
      if (typeof m.order !== 'number' || !Number.isSafeInteger(m.order)) throw Error('排序值必须为整数。')
      map.order = m.order
    }
    return map
  })
}
function rules(items: unknown) {
  if (!Array.isArray(items) || !items.length || items.length > 64)
    throw Error('自定义视图需要 1 至 64 条规则。')
  return items.map((r): Rule => {
    if (!record(r) || !valid(r.kind) || !Object.hasOwn(operations, r.kind)) throw Error('无效的规则类型。')
    const rule: Rule = { kind: r.kind as Rule['kind'] }
    if (r.appType) {
      if (!valid(r.appType)) throw Error('应用标识最长 256 字节。')
      rule.appType = r.appType.trim()
    }
    if (rule.kind === 'stripEffort') return rule
    if (!valid(r.pattern)) throw Error('请填写匹配模式，最长 256 字节。')
    rule.pattern = r.pattern.trim()
    if (
      rule.kind === 'keepSegments' &&
      (!/^\d+$/.test(rule.pattern) || Number(rule.pattern) < 1 || Number(rule.pattern) > 256)
    )
      throw Error('保留段数应为 1 至 256 的整数。')
    if (rule.kind === 'stripSuffix' && rule.pattern.split(',').some((s) => !s.trim()))
      throw Error('后缀之间用逗号分隔，每项不能为空。')
    if (hasTarget(rule.kind)) {
      if (!valid(r.target)) throw Error('请填写归类后的模型名，最长 256 字节。')
      rule.target = r.target.trim()
    }
    return rule
  })
}

export function normalize(data: unknown): Display {
  if (!record(data) || !valid(data.view) || !Object.hasOwn(projections, data.view))
    throw Error('未知的模型归类方式。')
  const result: Display = { view: data.view as Display['view'] }
  if (data.candidate === true) result.candidate = true
  if (data.view === 'custom') result.rules = rules(data.rules)
  for (const k of ['nodes', 'models'] as const)
    if (data[k]) {
      const values = mappings(data[k])
      if (values.length) result[k] = values
    }
  return result
}

type Setting = { display?: Display; remember: boolean }
export function useDisplay(node: string) {
  const key = 'agentdrome.report-layout.v1.' + node
  const [setting, update] = useState<Setting>(() => {
    try {
      const data = localStorage.getItem(key)
      if (data) return { display: normalize(JSON.parse(data)), remember: true }
    } catch {
      /* Blocked storage or an invalid old layout cannot prevent opening the report. */
    }
    return { remember: false }
  })
  function apply(display?: Display, remember = false) {
    if (remember && display) {
      try {
        localStorage.setItem(key, JSON.stringify(display))
      } catch {
        throw Error('浏览器无法保存规则，请取消记住选项。')
      }
    } else if (setting.remember) {
      try {
        localStorage.removeItem(key)
      } catch {
        throw Error('浏览器无法移除已保存的展示规则。')
      }
    }
    update({ display, remember })
  }
  return { ...setting, apply }
}
