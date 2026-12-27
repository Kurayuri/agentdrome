import { record } from '../../contracts'

export const maxUpload = 128 * 1024 * 1024
const root = 'manifest.json'
const prefix = 'ADPK1\n'
const utf8 = new TextEncoder()

export class SelectionError extends Error {}

function check(condition: unknown, message: string): asserts condition {
  if (!condition) throw new SelectionError(message)
}

const hex = (value: ArrayBuffer) =>
  Array.from(new Uint8Array(value), n => n.toString(16).padStart(2, '0')).join('')

async function bytes(blob: Blob) {
  return crypto.subtle.digest('SHA-256', await blob.arrayBuffer())
}

export async function sha256(blob: Blob) {
  return hex(await bytes(blob))
}

function directory(files: File[]) {
  check(files.length > 0 && files.length <= 257, '请选择一个目录，最多上传 257 个文件。')
  const entries = new Map<string, File>()
  const seen = new Map<string, string>()
  const folder = files[0].webkitRelativePath?.split('/')[0]
  check(folder && folder !== '..' && folder !== '.', '请使用支持目录选择的浏览器，并选择包含 manifest.json 的目录。')
  let size = prefix.length
  for (const file of files) {
    const [parent, ...parts] = file.webkitRelativePath.split('/')
    const path = parts.join('/')
    check(parent === folder && parts.at(-1) === file.name && parts.length <= 16 &&
      path.length <= 256 && parts.every(part =>
        /^[A-Za-z0-9_.-]{1,128}$/.test(part) && !part.startsWith('.') && !part.endsWith('.')),
    '包内路径无效。请检查路径层级、隐藏文件和文件名，只允许英文字母、数字、点、下划线和短横线。')
    // Mirror the host's checks for case-folded names and file/directory aliases.
    for (let i = 1; i <= parts.length; i++) {
      const name = parts.slice(0, i).join('/')
      const previous = seen.get(name.toLowerCase())
      check(!previous || (i < parts.length && previous === name && !entries.has(name)),
        '存在重名文件或目录，请同时检查大小写。')
      seen.set(name.toLowerCase(), name)
    }
    size += 8 + path.length + file.size
    check(size <= maxUpload, '目录包连同文件名和传输头的大小不能超过 128 MiB。')
    entries.set(path, file)
  }
  const file = entries.get(root)
  check(file && file.size > 0 && file.size <= 1024 * 1024, '包根目录需要一份不超过 1 MiB 的 manifest.json。')
  return { file, entries }
}

async function resources(file: File) {
  let manifest: unknown
  try {
    manifest = JSON.parse(new TextDecoder('utf-8', { fatal: true }).decode(await file.arrayBuffer()))
  } catch {
    throw new SelectionError('无法读取 manifest.json，请核对 UTF-8 编码及 JSON 格式。')
  }
  check(record(manifest) && Array.isArray(manifest.resources) && manifest.resources.length <= 256,
    '资源声明无效，最多允许 256 个资源文件。')
  const declared = new Map<string, string>()
  for (const item of manifest.resources) {
    check(record(item) && typeof item.path === 'string' && item.path !== root && !declared.has(item.path) &&
      typeof item.sha256 === 'string' && /^[a-f0-9]{64}$/.test(item.sha256), '资源路径重复或 SHA-256 声明无效。')
    declared.set(item.path, item.sha256)
  }
  return declared
}

function length64(length: number) {
  const buffer = new ArrayBuffer(8)
  new DataView(buffer).setBigUint64(0, BigInt(length))
  return buffer
}

export type UploadFile = { file: File; sha256: string; inventory?: string; paths?: string[] }

// The transport digest binds the ordered ADPK1 envelope. The independent
// content digest follows PackageCandidate::verify, including raw manifest bytes.
export async function prepareDirectory(files: File[], signal: AbortSignal): Promise<UploadFile> {
  const { entries, file } = directory(files)
  const declared = await resources(file)
  check(declared.size + 1 === entries.size && [...declared.keys()].every(name => entries.has(name)),
    '目录与资源清单不一致。请移除未声明文件，检查路径和缺失资源。')
  const wire: BlobPart[] = [prefix]
  const content: BlobPart[] = ['agentdrome-package\0v1\0']
  // Paths are restricted to ASCII, so default sort also orders UTF-8 bytes.
  const paths = [...entries.keys()].sort()
  for (const path of paths) {
    signal.throwIfAborted()
    const item = entries.get(path)!
    const name = utf8.encode(path)
    const header = new DataView(new ArrayBuffer(8))
    header.setUint32(0, name.length)
    header.setUint32(4, item.size)
    const hash = await bytes(item)
    check(path === root || hex(hash) === declared.get(path), '资源摘要不匹配，请重新取得可信目录。')
    wire.push(header.buffer, name, item)
    content.push(length64(name.length), name, length64(item.size), hash)
  }
  signal.throwIfAborted()
  const upload = new File(wire, 'package.adpk')
  return { file: upload, sha256: await sha256(upload), inventory: await sha256(new Blob(content)), paths }
}
