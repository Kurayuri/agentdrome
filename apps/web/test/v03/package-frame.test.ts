// @vitest-environment jsdom
import { expect, it } from 'vitest'
import { parseExpression } from '../../src/custom-views/package/expression'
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

it('parses inert trees with addition before comparison and right-associative choices', () => {
  expect(parseExpression("value + 0.5 === 1 ? 'yes' : false ? null : value")).toEqual([
    '?:', ['===', ['+', ['value'], ['literal', 0.5]], ['literal', 1]], ['literal', 'yes'],
    ['?:', ['literal', false], ['literal', null], ['value']],
  ])
  const html = read('<label>值<output data-field="value" data-js="(value === null) ? &quot;无&quot; : value"/></label>')
  expect(parse(html)?.blocks[0].outputs[0].expression).toEqual([
    '?:', ['===', ['value'], ['literal', null]], ['literal', '无'], ['value'],
  ])
})

it('requires the full restricted grammar and a declared read output', () => {
  for (const source of ['', ' ', '1 2', 'valuex', 'value +', 'value == null', 'value === 1 === true',
    'a', 'foo(value)', 'value.length', "value['key']", 'value = 1', '()=>1', '1;2', 'true ? value',
    'null ?? 0', 'true || false', 'value /*comment*/', '(-1)', '01', '.1', '1e2', '1.0000001',
    '1000000000000000', 'NaN', 'Infinity', "'bad\\n'", "'bad\u202e'", "'unterminated", '(value', 'value)'])
    expect(() => parseExpression(source)).toThrow()
  const attribute = ' data-js="value"'
  const input = '<label>项<input type="text" name="name"' + attribute + '/></label>'
  for (const html of [
    read(control.replace('output', 'output data-js="value.name"')),
    read(control.replace('output', 'output data-js=""')),
    read(control.replace('label', 'label' + attribute)),
    read(input + control), read(control + '<aside' + attribute + '/>'),
  ]) expect(parse(html)).toBeUndefined()
  expect(parse('<main><section data-preview="">' + input + '</section></main>', { effect: 'write' }, true))
    .toBeUndefined()
})

it('limits total text, literal length, nesting, tree height and independent node count', () => {
  const parentheses = '('.repeat(7) + 'value' + ')'.repeat(7)
  const chain = '1+'.repeat(7) + '1'
  let tree = '1'
  for (let i = 0; i < 4; i++) tree = '(' + tree + '+' + tree + ')'
  const full = tree.replace('1+1', 'true?1:0')
  for (const source of ['value' + ' '.repeat(251), "'" + '字'.repeat(64) + "'", parentheses, chain, full])
    expect(parseExpression(source)).toBeDefined()
  for (const source of ['value' + ' '.repeat(252), "'" + '字'.repeat(65) + "'", '(' + parentheses + ')',
    chain + '+1', tree + '+1', 'true?'.repeat(8) + '1' + ':0'.repeat(8)])
    expect(() => parseExpression(source)).toThrow()
})

it('exposes one own scalar per expression, preserving types without invoking property getters', () => {
  const block = parse(read(control.replace('output', 'output data-js="value"') +
    '<label>比例<output data-field="rate" data-format="percent" data-js="value"/></label>'))!.blocks[0]
  for (const value of [true, false, 0, 2.5, '0', '未知', '', 'a'.repeat(1024)])
    expect(project(block, { value, rate: 0, other: 'hidden' })).toEqual([value, 0])
  for (const value of [null, undefined, [], {}, NaN, Infinity, 'a'.repeat(1025), 'bad\u202e'])
    expect(project(block, { value, rate: value })).toEqual([null, null])
  for (const result of [null, [], { rate: 101 }, { rate: '5' }, Object.create({ value: 2, rate: 5 }),
    { get value() { throw Error('must not run') } }])
    expect(project(block, result)).toEqual([null, null])
})
