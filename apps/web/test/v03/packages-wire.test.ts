// @vitest-environment node
import { createHash } from 'node:crypto'
import { expect, it } from 'vitest'
import { maxUpload, prepareDirectory } from '../../src/management/plugins/packages-wire'

function resource(path: string, content: string) {
  const file = new File([content], path.split('/').at(-1)!)
  Object.defineProperty(file, 'webkitRelativePath', { value: path })
  return file
}

const digest = (text: string) => createHash('sha256').update(text).digest('hex')
const folder = '本地目录/'
const root = folder + 'manifest.json'
const code = 'export const n = 5\n'
const script = 'bin/hello.mjs'
const manifest = JSON.stringify({ resources: [{ path: script, sha256: digest(code) }] }) + '\n'
const prepare = (...files: File[]) => prepareDirectory(files, new AbortController().signal)

it('strips the selected root and binds the exact sorted ADPK1 bytes and package inventory separately', async () => {
  const result = await prepare(resource(root, manifest), resource(folder + script, code))
  const envelope = [Buffer.from('ADPK1\n')]
  const packageHash = createHash('sha256').update('agentdrome-package\0v1\0')
  const u64 = (value: number) => {
    const field = Buffer.alloc(8)
    field.writeBigUInt64BE(BigInt(value))
    return field
  }
  for (const [path, body] of [[script, code], ['manifest.json', manifest]]) {
    const header = Buffer.alloc(8)
    header.writeUInt32BE(path.length, 0)
    header.writeUInt32BE(body.length, 4)
    envelope.push(header, Buffer.from(path), Buffer.from(body))
    packageHash.update(u64(path.length)).update(path).update(u64(body.length)).update(Buffer.from(digest(body), 'hex'))
  }
  const wire = Buffer.concat(envelope)
  expect(result.paths).toEqual([script, 'manifest.json'])
  expect(Buffer.from(await result.file.arrayBuffer())).toEqual(wire)
  expect(result.sha256).toBe(createHash('sha256').update(wire).digest('hex'))
  expect(result.inventory).toBe(packageHash.digest('hex'))
})

it.each(['../escape', 'bin/../escape', 'bin\\file', '.env', '/x', 'file.', 'dir//file',
  'a/'.repeat(16) + 'file', 'a'.repeat(129)])('rejects ambiguous resource path %s', async bad => {
  await expect(prepare(resource(root, manifest), resource(folder + bad, code))).rejects.toThrow('路径无效')
})

it('rejects duplicate names, folded directories and files acting as directories', async () => {
  for (const name of [script, 'BIN/another', 'bin', 'bin/HELLO.mjs', script + '/nest']) {
    await expect(prepare(resource(root, manifest), resource(folder + script, code),
      resource(folder + name, ''))).rejects.toThrow('重名')
  }
})

it('bounds the envelope before reading resources and refuses unexpected files and altered content', async () => {
  const data = resource(folder + script, code)
  const big = resource(folder + script, code)
  Object.defineProperty(big, 'size', { value: maxUpload })
  const valid = resource(root, manifest)
  await expect(prepare(big, valid)).rejects.toThrow('128 MiB')
  await expect(prepare(...Array(258).fill(data))).rejects.toThrow('257')
  await expect(prepare(data)).rejects.toThrow('根目录')
  await expect(prepare(valid)).rejects.toThrow('资源清单不一致')
  await expect(prepare(valid, data, resource(folder + 'private', ''))).rejects.toThrow('资源清单不一致')
  await expect(prepare(valid, resource(folder + script, code + ' '))).rejects.toThrow('资源摘要不匹配')
  await expect(prepare(valid, resource('other/' + script, code))).rejects.toThrow('路径无效')
})
