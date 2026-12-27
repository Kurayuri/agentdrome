import { number } from './ui'

export function PromptGroups({ count, performance }: { count?: number; performance?: boolean }) {
  if (!count) return null
  return (
    <p className="panel-note">
      {performance
        ? '性能统计已排除 ' + number(count) + ' 条 Grok Build 轮次汇总。'
        : '总数中包含 ' + number(count) + ' 条 Grok Build 轮次汇总。'}
      每个“提示词 × 模型”计一条，可能包含多次调用。旧代理明细可能覆盖同一轮的部分调用，请先核对重叠。
    </p>
  )
}
