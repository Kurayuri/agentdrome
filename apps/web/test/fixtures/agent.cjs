#!/usr/bin/env node
// Only used by the disposable paired node. Never contact a production endpoint.
async function run() {
  switch (process.argv.slice(2).join(' ')) {
    case 'help login':
      return '--status'
    case 'login --status':
      if (require('node:fs').existsSync(require('node:path').join(__dirname, 'fixture-signed-out')))
        process.exitCode = 1
      return
    case 'help usage':
      return '--json'
    case 'usage --json':
      return JSON.stringify({
        status: 'SUCCESS',
        groups: [
          {
            name: '测试额度',
            buckets: [{ id: 'daily', window: '24h', remaining_fraction: 0.75, remaining_count: 30 }],
          },
        ],
      })
    case 'fixture-sample': {
      const endpoint = new URL(process.env.GOOGLE_GEMINI_BASE_URL)
      if (endpoint.hostname !== '127.0.0.1' || endpoint.protocol !== 'http:') throw new Error()
      const response = await fetch(
        endpoint.href.replace(/\/$/, '') + '/v1beta/models/sample-model:generateContent',
        {
          method: 'POST',
          redirect: 'error',
          signal: AbortSignal.timeout(10_000),
          headers: { 'Content-Type': 'application/json', 'X-Goog-Api-Key': process.env.GEMINI_API_KEY },
          body: JSON.stringify({ contents: [] }),
        },
      )
      if (!response.ok || (await response.json()).modelVersion !== 'sample-model') throw new Error()
      return
    }
    default:
      process.exitCode = 2
  }
}
run().then(
  (value) => {
    if (value) console.log(value)
  },
  () => {
    process.exitCode = 1
  },
)
