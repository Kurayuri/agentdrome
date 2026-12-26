// @vitest-environment jsdom
import { cleanup, render, screen } from '@testing-library/react'
import { afterEach, expect, it } from 'vitest'
import { ArchiveResult, validArchive } from '../src/LedgerBackups'

const id = 'telemetry.recover'
const result = {
  name: 'copy',
  operation: id,
  source_node: 'sample',
  records: 10,
  counts: { nodes: 2, details: 4, days: 1, gateway: 3, observations: 2 },
  sha256: 'b'.repeat(64),
  safe: true,
  verified: false,
  conflicts: 0,
  inserted: 2,
  duplicates: 8,
}
const preview = { status: 'preview', operation_id: '1', result } as const

afterEach(cleanup)

it('counts retired event markers separately and still accepts older backups', () => {
  const counts = { ...result.counts, retired: 3 }
  const updated = { ...preview, result: { ...result, counts, records: 13, duplicates: 11 } }
  expect(validArchive(preview, id)).toBe(true)
  expect(validArchive(updated, id)).toBe(true)
  expect(validArchive({ ...preview, result: { ...result, counts } }, id)).toBe(false)
  expect(validArchive({ ...preview, result: { ...result, counts: { ...counts, retired: null } } }, id)).toBe(
    false,
  )
  render(<ArchiveResult id={id} reply={updated} />)
  expect(screen.getByText(/去重标记 3/)).toBeTruthy()
})

it('checks backup and merge counters and requires a verified receipt on completion', () => {
  expect(validArchive(preview, id)).toBe(true)
  expect(validArchive(preview, 'telemetry.backup')).toBe(false)
  expect(validArchive({ status: 'ok', result }, id)).toBe(false)
  expect(validArchive({ status: 'ok', result: { ...result, verified: true } }, id)).toBe(true)
  for (const invalid of [
    { safe: false },
    { conflicts: 1 },
    { sha256: null },
    { records: 9 },
    { inserted: 1 },
    { counts: {} },
    { name: '../copy' },
  ]) {
    expect(validArchive({ ...preview, result: { ...result, ...invalid } }, id)).toBe(false)
  }
})
it('displays distinct gateway data and warns about conflicting history', () => {
  render(<ArchiveResult id={id} reply={{ ...preview, result: { ...result, safe: false, conflicts: 2 } }} />)
  expect(screen.getByText(/已有记录与备份冲突/)).toBeTruthy()
  expect(screen.getByText(/明细 4 · 网关 3 · 日汇总 1 · 配额 2/)).toBeTruthy()
  expect(screen.queryByText('已通过')).toBeNull()
})
