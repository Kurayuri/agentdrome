#!/usr/bin/env node
// Isolated executable fixture. Uses only its own temporary plugin directory.
const fs = require('node:fs')
const readline = require('node:readline')
const path = require('node:path')
const manifest = {
  id: 'demo',
  name: '任务队列测试插件',
  version: '1.0.0',
  protocol: 1,
  // A local-only optional dependency. No calls or extra grants are needed.
  requires: ['pricing.list'],
  capabilities: [
    { id: 'queue.inspect', title: '查看队列', effect: 'read', presentation: 'table' },
    {
      id: 'queue.resize',
      title: '调整并发数',
      effect: 'write',
      description: '仅更新测试队列，已在运行的任务会继续执行。',
      input_schema: {
        type: 'object',
        additionalProperties: false,
        required: ['workers'],
        properties: { workers: { type: 'integer', title: '并发任务数', minimum: 1, maximum: 8 } },
      },
    },
  ],
}

function run(frame) {
  if (frame.method === 'manifest') return manifest
  const file = path.join(process.env.AGENTDROME_PLUGIN_DATA, 'count.json')
  const before = fs.existsSync(file) ? JSON.parse(fs.readFileSync(file, 'utf8')) : 1
  const { phase, input } = frame.params
  if (phase === 'query') return [{ name: '构建队列', workers: before, status: 'ready' }]
  if (phase === 'apply') fs.writeFileSync(file, JSON.stringify(input.workers), { mode: 0o600 })
  return { previous: before, next: input.workers }
}

const input = readline.createInterface({ input: process.stdin })
input.once('line', (line) => {
  const frame = JSON.parse(line)
  process.stdout.write(JSON.stringify({ jsonrpc: '2.0', id: frame.id, result: run(frame) }) + '\n')
  input.close()
})
