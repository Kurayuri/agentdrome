// @vitest-environment jsdom
import { cleanup, fireEvent, screen, within } from '@testing-library/react'
import { afterEach, expect, it, vi } from 'vitest'
import { access, button, documentBundle, imported, live, ok, plan, preview, setup, text } from './fixture'

afterEach(() => {
  cleanup()
  vi.restoreAllMocks()
  vi.unstubAllGlobals()
})

it('previews the pinned classification, permits cancellation and sends only the operation ID to confirm', async () => {
  const { user, open, respond, commands } = setup()
  await open()
  respond(() => preview(plan))
  await user.click(button('归档'))
  await screen.findByText('预览归档')
  expect(commands().at(-1)).toEqual({
    access, action: 'invoke', capability: 'sessions.archive',
    input: { id: live.id, revision: live.revision, archived: true },
  })
  expect(screen.getByRole('dialog').textContent).not.toContain(text)
  await user.click(button('取消'))
  expect(commands().some((c) => c.action === 'confirm')).toBe(false)
  await user.click(button('归档'))
  respond(() => ok(plan))
  await user.click(button('确认归档'))
  await screen.findByText(/阅读器已更新/)
  expect(commands().at(-1)).toEqual({ access, action: 'confirm', operation_id: 'review-1' })
  expect(screen.queryByText(live.title)).toBeNull()
  expect(document.body.textContent).not.toContain(text)
})

it.each([
  { ...plan, id: imported.id },
  { ...plan, action: 'hide' },
  { ...plan, archived: false },
  { ...plan, revision: live.revision },
  { ...plan, native_modified: true },
])('withholds confirmation for an inconsistent write plan %#', async (result) => {
  const { user, open, respond, commands } = setup()
  await open()
  respond(() => ({ status: 'preview', result, operation_id: 'operation' }))
  await user.click(button('归档'))
  await screen.findByText(/无法预览/)
  expect(screen.queryByRole('dialog')).toBeNull()
  expect(commands().some((c) => c.action === 'confirm')).toBe(false)
})

it('discards a mismatched receipt without replaying the confirmation', async () => {
  const { user, open, respond, commands } = setup()
  await open()
  respond(() => preview(plan))
  await user.click(button('归档'))
  respond(() => ok({ ...plan, hidden: true }))
  await user.click(button('确认归档'))
  await screen.findByText(/请先重新检索/)
  expect(screen.queryByText('确认归档')).toBeNull()
  expect(screen.queryByText('归档')).toBeNull()
  expect(commands().filter((c) => c.action === 'confirm')).toHaveLength(1)
})

it.each([true, false])('allows a hide preview only for the selected imported copy (hidden=%s)', async (hidden) => {
  const { user, open, respond, commands } = setup()
  await open({ ...imported, hidden })
  respond(() => preview({ ...plan, id: imported.id, action: 'hide', archived: false, hidden: !hidden }))
  await user.click(button(hidden ? '恢复显示' : '隐藏副本'))
  await screen.findByRole('dialog')
  expect(commands().at(-1)).toEqual({
    access, action: 'invoke', capability: 'sessions.hide',
    input: { id: imported.id, revision: imported.revision, hidden: !hidden },
  })
})

it('cannot export a partial rollout', async () => {
  const { user, open, commands } = setup()
  await open({ ...live, partial: true })
  expect(screen.getByText(/暂不能导出/)).toBeTruthy()
  await user.click(button('导出 JSON'))
  expect(commands()).toHaveLength(2)
})

it('downloads only the requested complete bundle and immediately revokes the local object URL', async () => {
  const { user, open, commands, respond } = setup()
  await open()
  const create = vi.fn(() => 'blob:fixture')
  const revoke = vi.fn()
  const click = vi.spyOn(HTMLAnchorElement.prototype, 'click').mockImplementation(() => {})
  vi.stubGlobal('URL', class extends URL {
    static createObjectURL = create
    static revokeObjectURL = revoke
  })
  respond(() => ok({ bundle: { ...documentBundle.bundle, session: { ...documentBundle.bundle.session, session_id: 'other' } } }))
  await user.click(button('导出 JSON'))
  await screen.findByText(/超过 2 MiB 的导出限制/)
  expect(click).not.toHaveBeenCalled()
  respond(() => ok(documentBundle))
  await user.click(button('导出 JSON'))
  await screen.findByText(/已请求下载/)
  expect(create).toHaveBeenCalledTimes(1)
  expect(click).toHaveBeenCalledTimes(1)
  expect(revoke).toHaveBeenCalledWith('blob:fixture')
  expect(commands().at(-1)).toEqual({
    access, action: 'invoke', capability: 'sessions.export', input: { id: live.id, revision: live.revision },
  })
})

it.each([true, false])('previews an explicit file import without overwriting an existing copy (changed=%s)', async (changed) => {
  const { user, unlock, respond, commands } = setup()
  await unlock()
  const receipt = { ...plan, id: imported.id, action: 'import' as const, archived: !changed, hidden: !changed, changed }
  respond(() => preview(receipt))
  await user.click(button('导入文本包'))
  const file = new File([JSON.stringify(documentBundle)], 'synthetic.json', { type: 'application/json' })
  await user.upload(screen.getByLabelText('文本包'), file)
  expect(commands()).toEqual([])
  // jsdom's native required check cannot see user-event's synthetic
  // FileList. Chromium separately exercises the real submit button.
  expect((button('预览导入') as HTMLButtonElement).disabled).toBe(false)
  fireEvent.submit(button('预览导入').closest('form')!)
  await screen.findByText('预览导入副本')
  expect(commands()).toEqual([{ access, action: 'invoke', capability: 'sessions.import', input: documentBundle }])
  const dialog = screen.getByRole('dialog')
  expect(dialog.textContent).not.toContain(text)
  if (changed) {
    respond(() => ok(receipt))
    await user.click(button('确认导入副本'))
    await screen.findByText(/阅读器已更新/)
  } else {
    expect(within(dialog).getByText(/已存在相同副本/)).toBeTruthy()
    expect(screen.queryByText('确认导入副本')).toBeNull()
  }
})

it.each(['{}', 'not JSON', JSON.stringify({ ...documentBundle, extra: 'raw' }), 'x'.repeat(2 * 1024 * 1024 + 12)])(
  'rejects malformed or oversized input locally %#',
  async (raw) => {
    const { user, unlock, commands } = setup()
    await unlock()
    await user.click(button('导入文本包'))
    await user.upload(screen.getByLabelText('文本包'), new File([raw], 'bad.json', { type: 'application/json' }))
    fireEvent.submit(button('预览导入').closest('form')!)
    await screen.findByText(/无法导入/)
    expect(commands()).toEqual([])
  },
)

it('offers only a read-only storage projection and never deletes data', async () => {
  const { user, unlock, respond, commands } = setup()
  await unlock()
  respond(() => ok({
    live: { files: 2, bytes: 20 }, imported: { files: 3, bytes: 33 },
    candidates: { files: 1, bytes: 7 }, preview_only: true, skipped: 1,
  }))
  await user.click(button('清理预览'))
  const dialog = await screen.findByRole('dialog')
  expect(within(dialog).getByText(/仅统计文件/)).toBeTruthy()
  expect(within(dialog).getByText('1 个文件 · 7 字节')).toBeTruthy()
  expect(within(dialog).getByText(/跳过 1 项/)).toBeTruthy()
  expect(within(dialog).queryByRole('button', { name: /删除|清理|确认/ })).toBeNull()
  expect(commands()).toEqual([{ access, action: 'invoke', capability: 'sessions.storage', input: {} }])
})
