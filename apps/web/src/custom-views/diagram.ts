import type { Layout } from './contract'
import type { Connection, Graph } from './projection'

// All text, classes, colors and paths originate here. The guest is a static
// drawing, with neither a script runtime nor a postMessage/RPC bridge.
const csp = "default-src 'none'; base-uri 'none'; form-action 'none'; script-src 'none'; connect-src 'none'; style-src 'none'"
const colors = {
  indigo: { primary: '#484fc7', pale: '#eeefff', edge: '#7178e6' },
  teal: { primary: '#087e73', pale: '#e2f7f2', edge: '#229e8f' },
}

export const ordinal = (index: number) => (index + 1).toString().padStart(2, '0')

export function diagram(graph: Graph, layout: Layout, focus?: number, available = 690) {
  const { accounts, devices, links } = graph
  const reverse = layout.direction === 'devices-first'
  const palette = layout.palette === 'teal' ? colors.teal : colors.indigo
  // Rotate the flow on narrow screens while keeping labels horizontal.
  // Larger diagrams scroll in one direction instead of shrinking the text.
  const vertical = available < 690
  const columns = vertical ? [42, 162, 282] : [12, 256, 500]
  const left = columns[reverse ? 2 : 0]
  const middle = columns[1]
  const right = columns[reverse ? 0 : 2]
  const slots = accounts.reduce((total, n) => total + Math.max(n, 1), 0)
  const rows = Math.max(slots, devices.length)
  const height = vertical ? 348 : 52 + Math.max(rows, 3) * 68
  const canvas = vertical ? Math.max(244, rows * 118 + 8, Math.floor(available) - 18) : 672
  const width = vertical ? 108 : 160
  const center = (row: number, count: number) => Math.round(
    vertical ? 4 + (canvas - 8) * (row + 0.5) / count : 40 + (height - 44) * (row + 0.5) / count,
  )
  const counts = devices.map((_, i) => links.filter((l) => l.device === i).length)
  const order = devices.map((_, i) => i)
  if (layout.order === 'most-assigned') order.sort((a, b) => counts[b] - counts[a])
  const position = (index: number) => center(order.indexOf(index), devices.length)
  const lines: string[] = []
  const cards: string[] = []

  function title(col: number, label: string, count: number) {
    cards.push(`<text x="${col + 4}" y="23" fill="#64748b" font-size="13" font-weight="600">${label} · ${count}</text>`)
  }
  function card(col: number, y: number, label: string, detail: string, active: boolean, accent = false) {
    const ink = accent ? palette.primary : '#23314b'
    const px = vertical ? y - width / 2 : col
    const py = vertical ? col : y - 26
    cards.push(`<g transform="translate(${px} ${py})" opacity="${active ? 1 : 0.28}">
      <rect width="${width}" height="52" rx="10" fill="${accent ? palette.pale : '#fff'}"
        stroke="${accent ? palette.edge : '#d7deea'}"/>
      <circle cx="16" cy="19" r="4" fill="${accent ? palette.primary : '#7386a2'}"/>
      <text x="28" y="24" fill="${ink}" font-size="14" font-weight="600">${label}</text>
      <text x="${vertical ? 12 : 28}" y="41" fill="#54637d" font-size="${vertical ? 11 : 12}">${detail}</text>
    </g>`)
  }
  function connect(column: number, y1: number, y2: number, active: boolean, state?: Connection) {
    const start = column + (reverse ? 0 : vertical ? 52 : width)
    const end = start + (reverse ? -1 : 1) * (vertical ? 68 : 84)
    const mid = (start + end) / 2
    const point = (along: number, across: number) => vertical ? `${across} ${along}` : `${along} ${across}`
    const path = `M${point(start, y1)} ${layout.connections === 'step' ? 'L' : 'C'}` +
      `${point(mid, y1)} ${point(mid, y2)} ${point(end, y2)}`
    const line = !state ? '#7386a2' :
      state === 'expired' ? '#a2aabc' : state === 'expiring' ? '#cf7408' : palette.edge
    const dash = state === 'expired' ? '1 5' : state === 'expiring' ? '6 4' : 'none'
    lines.push(`<path d="${path}" stroke="${line}" stroke-dasharray="${dash}"
      stroke-width="${active && focus !== undefined ? 2.75 : 1.8}" opacity="${active ? 0.9 : 0.12}"/>`)
  }

  const total = accounts.reduce((a, n) => a + n, 0)
  if (vertical) {
    cards.push(`<text x="12" y="24" fill="#64748b" font-size="12" font-weight="600">${accounts.length} 个账号 · ${total} 个供应商 · ${devices.length} 台设备</text>`)
  } else {
    title(left, '托管账号', accounts.length)
    title(middle, '关联供应商', total)
    title(right, '授权设备', devices.length)
  }
  let slot = 0
  let provider = 0
  accounts.forEach((n, account) => {
    const edges = links.filter((l) => l.account === account)
    const active = focus === undefined || edges.some((l) => l.device === focus)
    const y = center(slot + (Math.max(1, n) - 1) / 2, slots)
    card(left, y, '账号 ' + ordinal(account), n + ' 个供应商', active, true)
    for (let offset = 0; offset < Math.max(1, n); offset++) {
      const py = center(slot++, slots)
      const title = n ? '供应商 ' + ordinal(provider++) : '未关联'
      card(middle, py, title, edges.length + ' 项设备授权', active)
      connect(left, y, py, active)
      for (const link of edges)
        connect(middle, py, position(link.device), focus === undefined || focus === link.device, link.state)
    }
  })
  devices.forEach((status, i) => {
    const state = status === 'online' ? '在线' : status === 'offline' ? '离线' : '未知'
    card(right, position(i), '设备 ' + ordinal(i), state + ' · ' + counts[i] + ' 个账号', focus === undefined || focus === i)
  })

  const html = `<!doctype html><html lang="zh-CN"><head><meta charset="utf-8">
    <meta http-equiv="Content-Security-Policy" content="${csp}"><meta name="referrer" content="no-referrer">
    <title>匿名设备关系图</title></head><body>
    <svg role="img" aria-label="账号、关联供应商与设备的授权关系" width="${canvas}" height="${height}"
      viewBox="0 0 ${canvas} ${height}" font-family="system-ui,sans-serif">
      <rect width="${canvas}" height="${height}" rx="12" fill="#f5f7fb"/>
      <g fill="none" stroke-linecap="round" stroke-linejoin="round">${lines.join('')}</g>
      ${cards.join('')}
    </svg></body></html>`
  return { html, height: height + 24, width: canvas + 18 }
}
