// The plugin supplies an inert description. Only host-created controls and
// scalar text cross the frame boundary. Never append a parsed node to a DOM.
import type { Capability, Fields } from '../../contracts'
import { parseExpression, type Expression, type Scalar } from './expression'

export interface PackagePage {
  node: string
  app: string
  instance: string
  generation: string
  plugin: string
  capability: string
  effect: Capability['effect']
  title: string
  html: string
  queries: string[]
  sha256: string
  epoch: string
}

type Style = Partial<Record<'backgroundColor' | 'color' | 'borderColor' | 'borderRadius' | 'padding', string>>
interface Input {
  name: string
  label: string
  type: 'text' | 'number'
  value: string
  minimum: number
}
interface Output {
  field: string
  label: string
  percent: boolean
  expression?: Expression
}
export interface Block {
  action: 'query' | 'preview'
  capability: string
  title: string
  description: string
  button: string
  style: Style
  inputs: Input[]
  outputs: Output[]
}

export interface Layout {
  title: string
  description: string
  style: Style
  blocks: Block[]
}

const id = /^[A-Za-z0-9][A-Za-z0-9._-]{0,95}$/
const color = /^#[0-9a-f]{6}$/i
const pixels = /^(?:[0-9]|1[0-9]|2[0-4])px$/
const plain = (value: string) => !/[\u0000-\u001f\u007f\u202a-\u202e\u2066-\u2069]/u.test(value)
const reserved = /^(?:constructor|prototype|api_?key|password|authorization|cookie|credential|secret|ticket|token|(?:access|refresh)_?token)$/i
const field = (name: string) => /^[a-zA-Z][a-zA-Z0-9_]{0,47}$/.test(name) && !reserved.test(name)
const natural = (value: string) => /^(0|[1-9][0-9]{0,15})$/.test(value) && Number.isSafeInteger(Number(value))

function check(condition: unknown): asserts condition {
  if (!condition) throw new Error('Unsupported package page')
}

// Do not pass style sheets, selectors, URLs, variable expressions, or even
// unknown property names to a CSS parser. The frame has its own baseline CSS.
function style(element: Element): Style {
  const style: Style = {}
  for (const rule of (element.getAttribute('style') ?? '').split(';')) {
    const pair = rule.split(':')
    if (pair.length !== 2) continue
    const [key, value] = pair.map(text => text.trim())
    if (key === 'background-color' && color.test(value)) style.backgroundColor = value
    if (key === 'border-color' && color.test(value)) style.borderColor = value
    if (key === 'color' && color.test(value)) style.color = value
    if (key === 'border-radius' && pixels.test(value)) style.borderRadius = value
    if (key === 'padding' && pixels.test(value)) style.padding = value
  }
  return style
}

// Text only. A nested script, control or unrelated element cannot change a label.
function text(element: Element | undefined, limit: number) {
  if (!element) return ''
  const value = Array.from(element.childNodes).filter(entry => entry.nodeType === Node.TEXT_NODE)
    .map(entry => entry.textContent).join(' ').trim().replace(/\s+/g, ' ')
  check(value.length <= limit && plain(value))
  return value
}

function child(parent: Element, tag: string) {
  return Array.from(parent.children).find(element => element.tagName === tag)
}

function block(section: Element, page: PackagePage, canPreview: boolean): Block {
  const preview = section.hasAttribute('data-preview')
  const query = section.getAttribute('data-query')
  if (preview) check(query === null && canPreview && ['write', 'refresh'].includes(page.effect))
  else check(query && page.queries.includes(query))
  const inputs: Input[] = []
  const outputs: Output[] = []
  for (const label of Array.from(section.children).filter(entry => entry.tagName === 'label')) {
    const caption = text(label, 64)
    const control = label.firstElementChild
    check(caption && control && label.children.length === 1)
    if (control.tagName === 'input') {
      const type = control.getAttribute('type')
      const name = control.getAttribute('name') ?? ''
      const value = control.getAttribute('value') ?? ''
      const minimum = control.getAttribute('min') ?? '0'
      check(type === 'text' || type === 'number')
      check(field(name) && !inputs.some(input => input.name === name))
      check(value.length <= 128 && plain(value) && natural(minimum))
      inputs.push({ label: caption, name, type, value, minimum: Number(minimum) })
    } else {
      const key = control.getAttribute('data-field') ?? ''
      check(!preview && control.tagName === 'output' && field(key))
      const output: Output = { label: caption, field: key, percent: control.getAttribute('data-format') === 'percent' }
      const source = control.getAttribute('data-js')
      if (source !== null) output.expression = parseExpression(source)
      outputs.push(output)
    }
  }
  check(inputs.length <= 12 && outputs.length <= 16 && (preview || outputs.length > 0))
  return {
    action: preview ? 'preview' : 'query',
    capability: query || page.capability,
    title: text(child(section, 'h2'), 80),
    description: text(child(section, 'p'), 400),
    button: preview ? '前往宿主预演' : text(child(section, 'button'), 40) || '查询',
    style: style(section), inputs, outputs,
  }
}

export function parsePage(page: PackagePage, canPreview: boolean): Layout | undefined {
  try {
    check(page.node && page.instance && page.generation && page.epoch && id.test(page.plugin) &&
      id.test(page.capability) && /^[a-f0-9]{64}$/.test(page.sha256))
    check(Array.isArray(page.queries) && page.queries.length <= 16 &&
      page.queries.every(query => id.test(query)) && new Set(page.queries).size === page.queries.length)
    check(typeof page.html === 'string' && page.html.length <= 65536 &&
      new TextEncoder().encode(page.html).length <= 65536)
    // XML parsing avoids HTML's speculative subresource loads. Exclude entity
    // definitions, processing instructions, XML namespaces and external DTDs.
    const source = page.html.replace(/^\s*<!doctype html>/i, '')
    check(!/<!|<\?|xmlns\s*[:=]/i.test(source))
    const xml = new DOMParser().parseFromString(source, 'application/xml')
    check(!xml.querySelector('parsererror') && xml.getElementsByTagName('*').length <= 192)
    const root = xml.documentElement
    const body = root.tagName === 'html' ? child(root, 'body') : undefined
    const main = body ? child(body, 'main') : root
    check(main?.tagName === 'main')
    const sections = Array.from(main.children).filter(entry => entry.tagName === 'section')
    check(sections.length > 0 && sections.length <= 12)
    const blocks = sections.map(section => block(section, page, canPreview))
    // An expression can only belong to an output of a declared query.
    check(xml.querySelectorAll('[data-js]').length ===
      blocks.flatMap(block => block.outputs).filter(output => output.expression).length)
    return {
      title: text(child(main, 'h1'), 96) || page.title,
      description: text(child(main, 'p'), 480),
      style: style(main), blocks,
    }
  } catch {
    return undefined
  }
}

export function inputs(block: Block, values: unknown): Fields | undefined {
  if (!Array.isArray(values) || values.length !== block.inputs.length) return
  const result: Fields = {}
  for (const [index, input] of block.inputs.entries()) {
    const value = values[index]
    if (typeof value !== 'string' || !plain(value) || value.length > 128) return
    if (input.type === 'number') {
      if (!natural(value) || Number(value) < input.minimum) return
      result[input.name] = Number(value)
    } else {
      result[input.name] = value
    }
  }
  return result
}

function scalar({ field, percent }: Output, result: unknown): Scalar {
  if (!result || typeof result !== 'object' || Array.isArray(result)) return null
  const value: unknown = Object.getOwnPropertyDescriptor(result, field)?.value
  if (percent) return typeof value === 'number' && value >= 0 && value <= 100 ? value : null
  if (typeof value === 'boolean' || (typeof value === 'number' && Number.isFinite(value))) return value
  return typeof value === 'string' && value.length <= 1024 && plain(value) ? value : null
}

export function project(block: Block, result: unknown) {
  return block.outputs.map(output => {
    const value = scalar(output, result)
    if (output.expression) return value
    if (value === null) return '未知'
    if (output.percent) return `${value}%`
    if (typeof value === 'boolean') return value ? '是' : '否'
    return String(value)
  })
}
