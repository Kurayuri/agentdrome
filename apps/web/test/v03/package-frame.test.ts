// @vitest-environment jsdom
import { expect, it } from 'vitest'
import { inputs, parsePage, project, type PackagePage } from '../../src/custom-views/package/template'

const page: PackagePage = {
  node: 'fixture', app: '', instance: 'default', generation: '1', epoch: 'example',
  plugin: 'demo', capability: 'summary.read', title: '测试', html: '', queries: ['summary.read'],
  sha256: 'a'.repeat(64), effect: 'read',
}
const control = '<label>值<output data-field="value"/></label>'
const read = (body: string) => '<main><section data-query="summary.read">' + body + '</section></main>'
const parse = (html: string, changes: Partial<PackagePage> = {}, preview = false) =>
  parsePage({ ...page, html, ...changes }, preview)

it('reconstructs controls without arbitrary nodes, executable attributes or URL values', () => {
  const layout = parse(`<main style="background-color:#fafafa; padding:16px; color:url(/blocked)">
    <h1>测试<script>untrusted</script></h1>
    <section data-query="summary.read" style="border-radius:1000px;position:fixed">
      <iframe src="/blocked" />${control}<button onclick="untrusted">读取</button>
    </section></main>`)
  expect(layout?.style).toEqual({ backgroundColor: '#fafafa', padding: '16px' })
  expect(layout?.blocks[0].style).toEqual({})
  expect(layout?.blocks[0].button).toBe('读取')
  expect(JSON.stringify(layout)).not.toMatch(/untrusted|blocked|iframe|position/)
})

it('rejects invalid, ambiguous and oversized controls before any action', () => {
  const native = '<label>数量<input name="n" type="number"/></label>'
  for (const bad of [
    '<!DOCTYPE html SYSTEM "external">' + read(control),
    '<?xml-stylesheet href="external"?>' + read(control),
    read(control).replace('<main>', '<main xmlns="other">'),
    read(control).replace('summary.read', 'other.read'),
    read(control).replace('data-query', 'data-preview'),
    read(control).replace('value', 'token'),
    read(control).replace('value', '__proto__'),
    read(control + native.repeat(2)),
    read(control + native.replace('number', 'password')),
    read(control.repeat(17)),
    read(control + '<span/>'.repeat(193)),
    read(control + '数'.repeat(22000)),
  ]) expect(parse(bad)).toBeUndefined()
})

it('allows only the host-bound preview and never projects write results', () => {
  const form = '<main><section data-preview=""><label>数量<input name="n" type="number" min="1"/></label>' +
    '<button>直接执行</button></section></main>'
  for (const effect of ['refresh', 'write'] as const) {
    expect(parse(form, { effect })).toBeUndefined()
    expect(parse(form.replace('<button>', control + '<button>'), { effect }, true)).toBeUndefined()
    const block = parse(form, { effect, queries: [] }, true)!.blocks[0]
    expect(block.button).toBe('前往宿主预演')
    expect(block.capability).toBe(page.capability)
    expect(project(block, { value: 'private' })).toEqual([])
    expect(inputs(block, ['12'])).toEqual({ n: 12 })
    for (const value of [[0], [], ['0'], ['01'], ['-3'], ['1.5'], ['1e2'], ['9007199254740992'],
      ['3', '4'], ['1'.repeat(129)], [{}]]) expect(inputs(block, value)).toBeUndefined()
  }
  expect(parse(form, { effect: 'read' }, true)).toBeUndefined()
})

it('maps only short own scalar fields, preserving zero and unknown separately', () => {
  const block = parse(read(control + '<label>比例<output data-field="rate" data-format="percent"/></label>'))!.blocks[0]
  expect(project(block, { value: false, rate: 0, extra: 'private' })).toEqual(['否', '0%'])
  expect(project(block, { value: 0, rate: null })).toEqual(['0', '未知'])
  for (const entry of [{ value: {}, rate: 101 }, { value: 'x'.repeat(1025), rate: -1 },
    { value: 'bad\u202e', rate: '2' }, Object.create({ value: 'inherited', rate: 12 })])
    expect(project(block, entry)).toEqual(['未知', '未知'])
})
