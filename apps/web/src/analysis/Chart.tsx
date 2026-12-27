import { useState } from 'react'
import { ArrowDownRight } from 'lucide-react'
import { Empty } from '../ui'

export type Point = {
  from: number
  to?: number
  label: string
  value: number | null
  tooltip: string
  breakBefore?: boolean
}

/** Numeric time axis. Absent buckets remain blank, reset boundaries break quota lines. */
export function Chart({
  title,
  points,
  start,
  end,
  drill,
  bars = false,
  ceiling = 0,
}: {
  title: string
  points: Point[]
  start: number
  end: number
  drill?: (index: number) => void
  bars?: boolean
  ceiling?: number
}) {
  const [index, set] = useState<number>()
  const sample = points.filter((p) => p.value != null && Number.isFinite(p.value))
  if (!sample.length) return <Empty title="此范围暂无可绘制的样本" />
  const active = Math.min(index ?? points.length - 1, points.length - 1)
  const focus = points[active]
  const high = Math.max(ceiling, ...sample.map((p) => p.value!))
  const low = Math.min(0, ...sample.map((p) => p.value!))
  const max = high === low ? low + 1 : high
  const axis = (n: number) => n.toLocaleString('zh-CN', { maximumSignificantDigits: 4 })
  const x = (n: number) => Math.max(0, Math.min(1, (n - start) / Math.max(1, end - start))) * 1000
  const y = (n: number) => 182 - (176 * (n - low)) / (max - low)
  const y0 = y(0)
  const center = (p: Point) => (x(p.from) + x(p.to ?? p.from)) / 2
  return (
    <figure className="report-chart">
      <div className="report-chart-value">
        <output>
          <span>{focus.label}</span>
          <strong>{focus.tooltip}</strong>
        </output>
        {drill && (
          <button className="link" onClick={() => drill(active)}>
            查看记录 <ArrowDownRight size={16} />
          </button>
        )}
      </div>
      <div className="report-plot">
        <div className="report-axis">
          <span>{axis(max)}</span>
          <span>{axis((max + low) / 2)}</span>
          <span>{axis(low)}</span>
        </div>
        <svg viewBox="0 0 1000 188" preserveAspectRatio="none" role="img" aria-label={title}>
          {[6, 94, 182].map((n) => (
            <line key={n} x1="0" x2="1000" y1={n} y2={n} stroke="#e4e8ef" />
          ))}
          {!bars && (
            <path
              d={points
                .map((p, i) =>
                  p.value == null
                    ? ''
                    : (p.breakBefore || points[i - 1]?.value == null ? 'M' : 'L') +
                      center(p) +
                      ',' +
                      y(p.value),
                )
                .join(' ')}
              stroke="#4a51d9"
              fill="none"
              strokeWidth="2"
              vectorEffect="non-scaling-stroke"
            />
          )}
          {points.map((p, i) => {
            if (p.value == null) return null
            const width = Math.max(0.45, Math.min(50, (x(p.to ?? p.from) - x(p.from)) * 0.74))
            const n = center(p)
            return bars ? (
              <rect
                key={i}
                x={n - width / 2}
                y={Math.min(y0, y(p.value))}
                width={width}
                height={Math.max(2, Math.abs(y0 - y(p.value)))}
                rx={Math.min(3, width / 2)}
                fill={active === i ? '#424cc5' : '#9298ed'}
              />
            ) : (
              <circle
                key={i}
                cx={n}
                cy={y(p.value)}
                r={active === i ? 5 : 3.5}
                fill={active === i ? '#182b60' : '#4a51d9'}
              />
            )
          })}
          <line
            x1={center(focus)}
            x2={center(focus)}
            y1="0"
            y2="186"
            stroke="#545b99"
            strokeDasharray="3 4"
            vectorEffect="non-scaling-stroke"
          />
          {points.map((p, i) => {
            const left = bars ? x(p.from) : i ? (center(p) + center(points[i - 1])) / 2 : 0
            const right = bars
              ? x(p.to ?? p.from)
              : i + 1 < points.length
                ? (center(p) + center(points[i + 1])) / 2
                : 1000
            return (
              <rect
                key={i}
                x={left}
                width={Math.max(0.5, right - left)}
                height="188"
                fill="transparent"
                cursor={drill ? 'pointer' : 'crosshair'}
                onPointerEnter={() => set(i)}
                onClick={() => {
                  set(i)
                  drill?.(i)
                }}
              >
                <title>
                  {p.label} · {p.tooltip}
                </title>
              </rect>
            )
          })}
        </svg>
      </div>
      {points.length > 1 && (
        <input
          aria-label={'浏览' + title}
          aria-valuetext={focus.label + ' · ' + focus.tooltip}
          type="range"
          min={0}
          max={points.length - 1}
          value={active}
          onChange={(e) => set(Number(e.target.value))}
        />
      )}
    </figure>
  )
}
