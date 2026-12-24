'use strict'

// Run by worker-exit.test.js in a process of its own, as this file's main
// thread and as its workers. Three owners connect, told apart by API key:
// `main` (the main thread), `other` (a worker that stays) and `target` (the
// worker that ends in `state`, the way `way` says).
//
// Prints one JSON line per step, the last one `done` with whether the main
// thread and `other` still work.

const { Worker, isMainThread, parentPort, workerData } = require('worker_threads')
const { RestClient, WebSocketClient } = require('../..')

const PRODUCTS = ['stock', 'futopt']
const RECONNECT_DELAY_MS = 2000
const LATENCY_TIMEOUT_MS = 2000
// After `target` ended: long enough for what it waited for to come, and for a
// reconnect it must not make.
const WATCH_MS = 3000
/** More than the socket buffers of both ends hold. */
const BIG = 'x'.repeat(16 * 1024 * 1024)
/** More than the outbound queue holds. */
const COMMANDS = 80

const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms))

function clients({ wsUrl, restUrl }, apiKey) {
  const ws = new WebSocketClient({
    apiKey,
    baseUrl: wsUrl,
    reconnect: { initialDelayMs: RECONNECT_DELAY_MS, maxDelayMs: RECONNECT_DELAY_MS },
  })
  const all = PRODUCTS.map((product) => ws[product])
  for (const client of all) client.on('error', () => {})
  return { all, rest: new RestClient({ apiKey, baseUrl: restUrl }) }
}

/** Resolves when each client has emitted `event` `times` times. */
function eachEmits(all, event, times = 1) {
  return Promise.all(all.map((client) => new Promise((resolve) => {
    let left = times
    client.on(event, () => {
      left -= 1
      if (left === 0) resolve()
    })
  })))
}

const connectAll = (all) => Promise.all(all.map((client) => client.connect()))

/** Connect, and leave commands waiting for a server that does not read. */
async function stall(all) {
  await connectAll(all)
  for (const client of all) client.ping({ filler: BIG })
  // Settles once the big frame is queued.
  await Promise.all(all.map((client) => client.measureLatency(1).catch(() => {})))
  for (const client of all) {
    for (let i = 0; i < COMMANDS; i += 1) client.subscribe({ channel: 'trades', symbol: `S${i}` })
  }
  await sleep(300)
}

/** Bring `target` to `state`. What it leaves pending never settles. */
async function reach(state, { all, rest }) {
  const ignore = (promise) => promise.catch(() => {})
  switch (state) {
    case 'REST requests in flight':
      ignore(rest.stock.intraday.quote('2330'))
      ignore(rest.stock.intraday.quote({ symbol: '2330' }))
      ignore(rest.stock.snapshot.quotes('TSE'))
      ignore(rest.stock.ownership.etfHoldings({ symbol: '0050' }))
      ignore(rest.futopt.intraday.quote('TXFA6'))
      await sleep(100)
      return
    case 'measureLatency() in flight':
      await connectAll(all)
      for (const client of all) ignore(client.measureLatency(LATENCY_TIMEOUT_MS))
      await sleep(100)
      return
    case 'connect() in progress': {
      const opened = eachEmits(all, 'connect')
      for (const client of all) ignore(client.connect())
      await opened
      return
    }
    case 'connected':
      await connectAll(all)
      return
    case 'waiting to reconnect': {
      const lost = eachEmits(all, 'disconnect')
      await connectAll(all)
      await lost
      return
    }
    case 'reconnect attempt in progress': {
      const reopened = eachEmits(all, 'connect', 2)
      await connectAll(all)
      await reopened
      return
    }
    case 'disconnect() in progress':
      await stall(all)
      for (const client of all) client.disconnect()
      await sleep(300)
      return
    case 'command waiting for the server':
      await stall(all)
      return
    default:
      throw new Error(`unknown state ${state}`)
  }
}

async function main() {
  const options = JSON.parse(process.argv[2])
  const say = (step, more) => console.log(JSON.stringify({ step, ...more }))
  const start = (apiKey) => new Worker(__filename, { workerData: { ...options, apiKey } })
  const says = (worker, what) => new Promise((resolve) => {
    worker.on('message', (message) => message[0] === what && resolve(message[1]))
  })

  const mine = clients(options, 'main')
  await connectAll(mine.all)
  const other = start('other')
  await says(other, 'ready')

  const target = start('target')
  const exited = new Promise((resolve) => {
    target.on('exit', resolve)
  })
  let failure = null
  target.on('error', (err) => {
    failure = err.message
  })
  await says(target, 'ready')
  if (options.way === 'terminate()') target.terminate()
  else target.postMessage('end')
  const code = await exited
  say('exited', { code, failure })

  await sleep(WATCH_MS)
  const answer = says(other, 'working')
  other.postMessage('check')
  say('done', { other: await answer, main: await works(mine) })
  for (const client of mine.all) client.disconnect()
  other.postMessage('disconnect')
}

/** Whether these clients are connected and get answers. */
async function works({ all, rest }) {
  try {
    for (const client of all) await client.measureLatency()
    await rest.stock.intraday.quote('2330')
    return true
  } catch (err) {
    return err.message
  }
}

async function worker() {
  const mine = clients(workerData, workerData.apiKey)
  parentPort.on('message', async (message) => {
    if (message === 'check') parentPort.postMessage(['working', await works(mine)])
    if (message === 'disconnect') {
      for (const client of mine.all) client.disconnect()
      parentPort.close()
    }
    if (message === 'end' && workerData.way === 'process.exit()') process.exit(3)
    if (message === 'end' && workerData.way === 'uncaught exception') {
      setImmediate(() => {
        throw new Error('left uncaught')
      })
    }
  })
  if (workerData.apiKey === 'target') await reach(workerData.state, mine)
  else await connectAll(mine.all)
  parentPort.postMessage(['ready'])
}

(isMainThread ? main : worker)()
