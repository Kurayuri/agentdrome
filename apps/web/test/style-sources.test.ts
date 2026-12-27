import { resolve } from 'node:path'
import tailwindcss from '@tailwindcss/vite'
import { build } from 'vite'
import { expect, it } from 'vitest'

it('collects utility classes from the console without scanning tests or other build inputs', async () => {
  // A class found only in this test must stay out of the bundle.
  // <div class="z-[912731]"></div>
  const result = await build({
    configFile: false,
    logLevel: 'silent',
    plugins: [tailwindcss()],
    build: { write: false, rollupOptions: { input: resolve('src/styles.css') } },
  })
  if (Array.isArray(result) || !('output' in result)) throw new Error('Expected one CSS build')
  const css = result.output
    .flatMap(item => item.type === 'asset' && item.fileName.endsWith('.css') ? [item.source] : [])
    .join('')
  expect(css).toMatch(/\.gap-2\s*\{/)
  expect(css).not.toContain('912731')
}, 15_000)
