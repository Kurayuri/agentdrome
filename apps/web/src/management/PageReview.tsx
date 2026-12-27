import type { Fields } from '../contracts'
import type { Entry } from '../navigation/packages'
import { translate } from '../ui'

export type PageTarget = { entry: Entry; packageId: string }
type Report = Fields & { version: string; warning: string }

export function pageReport(value: Fields, target: PageTarget | undefined): Report | undefined {
  if (!target?.packageId || value.package_id !== target.packageId || target.entry.effect === 'read' ||
      typeof value.version !== 'string' || !value.version || typeof value.warning !== 'string' ||
      !Object.hasOwn(value, 'preview')) return
  const { entry } = target
  for (const key of ['plugin', 'capability', 'app', 'instance', 'generation', 'title', 'effect'] as const) {
    if (value[key] !== entry[key]) return
  }
  return { ...value, version: value.version, warning: value.warning }
}

export function PageReview({ target: { entry, packageId }, report }: { target: PageTarget; report: Report }) {
  return (
    <section className="grid min-w-0 gap-3 [overflow-wrap:anywhere]">
      <strong>{packageId} · {report.version} · {translate(entry.effect)}</strong>
      <p>{[entry.title, entry.plugin, entry.capability, entry.app, entry.instance].filter(Boolean).join(' · ')}</p>
      <small>代际指纹 <code>{entry.generation}</code></small>
      <p>{report.warning}</p>
      <section aria-label="插件报告">
        <strong>插件报告</strong>
        <p>以下内容由插件提供。请自行核对，宿主未核实其陈述。</p>
        <pre dir="ltr" className="max-h-64 overflow-auto whitespace-pre-wrap break-all">
          {JSON.stringify(report.preview, null, 2).replace(/\p{Cf}/gu,
            char => '\\u{' + char.codePointAt(0)!.toString(16) + '}')}
        </pre>
      </section>
    </section>
  )
}
