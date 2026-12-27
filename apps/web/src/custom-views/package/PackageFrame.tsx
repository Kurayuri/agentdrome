import { useLayoutEffect, useRef, useState } from 'react'
import { connect, randomId, type Handlers } from './channel'
import { parsePage, type PackagePage } from './template'

export type { PackagePage } from './template'
interface Props extends Handlers { page: PackagePage }

const documentUrl = new URL('./frame.htm?no-inline', import.meta.url).href

export function PackageFrame(props: Props) {
  const { page } = props
  // Even if the host changes a binding in place, no previous result, form or
  // in-flight permission may survive on the new scope.
  const key = JSON.stringify([page.node, page.app, page.instance, page.generation, page.epoch,
    page.plugin, page.capability, page.effect, page.sha256, page.title, page.queries, page.html, !!props.preview])
  return <Session key={key} {...props} />
}

function Session({ page, query, preview }: Props) {
  const frame = useRef<HTMLIFrameElement>(null)
  const live = useRef<Handlers>({ query, preview })
  const [session] = useState(randomId)
  const [layout] = useState(() => parsePage(page, !!preview))
  const [closed, setClosed] = useState(false)

  useLayoutEffect(() => { live.current = { query, preview } }, [query, preview])
  useLayoutEffect(() => {
    if (closed || !frame.current || !layout) return
    return connect(frame.current, session, page, layout, () => live.current, () => setClosed(true))
  }, [closed, layout, session])

  if (!layout) return <p role="alert">页面声明不兼容，请使用宿主的能力入口。</p>
  if (closed) return <p role="alert">页面连接已结束，数据已清除。请核对目标与权限后重新打开。</p>
  return (
    <section aria-label="隔离插件页面">
      <p className="helper">页面由插件提供。请勿输入凭据。写入和刷新需在宿主中预演并确认。</p>
      <iframe ref={frame} title={page.title} sandbox="allow-scripts" referrerPolicy="no-referrer"
        {...{ credentialless: true }} src={documentUrl + '#' + session}
        width="100%" height="240" style={{ display: 'block', border: 0 }} />
    </section>
  )
}
