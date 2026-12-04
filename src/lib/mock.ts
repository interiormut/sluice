// A stand-in daemon for developing the UI in a browser. Downloads progress
// on timers; a URL containing "fail" fails, one containing "flaky" waits
// once, and "127.0.0.1" or "localhost" is a blocked target.

import type { Backend, Events } from './backend'
import type { Connection, ConnectionState, Download, Vpn } from './types'
import { DEFAULT_SOCKET } from './types'

type Handler = (payload: never) => void

const listeners = new Map<keyof Events, Set<Handler>>()
function emit<K extends keyof Events>(event: K, payload: Events[K]) {
  for (const h of listeners.get(event) ?? []) (h as (p: Events[K]) => void)(payload)
}

let connection: Connection = { kind: 'unix', path: DEFAULT_SOCKET }
let connState: ConnectionState = { state: 'connecting' }
let vpn: Vpn = {
  state: 'unconfigured',
  server: null,
  lastHandshakeAt: null,
  exitIp: null,
  exitIpCheckedAt: null,
  problems: [],
}
const downloads = new Map<string, Download>()
const flakyDone = new Set<string>()
let seq = 0

const delay = (ms: number) => new Promise((r) => setTimeout(r, ms))

function setConn(s: ConnectionState) {
  connState = s
  emit('connection://state', s)
}

function setVpn(v: Partial<Vpn>) {
  vpn = { ...vpn, ...v }
  emit('vpn://status', vpn)
}

function put(d: Download) {
  downloads.set(d.id, d)
  emit('downloads://upsert', d)
}

function list(): Download[] {
  return [...downloads.values()].reverse()
}

function fail(code: string, message: string): never {
  throw { code, message }
}

function nameFrom(url: string): string {
  try {
    const last = new URL(url).pathname.split('/').filter(Boolean).pop()
    return last ? decodeURIComponent(last) : 'download'
  } catch {
    return 'download'
  }
}

// One tick moves every running download along.
setInterval(() => {
  const running = [...downloads.values()].filter((d) => d.status === 'resolving' || d.status === 'downloading')
  const startable = [...downloads.values()].filter((d) => d.status === 'queued')
  if (vpn.state === 'up' || vpn.state === 'down') {
    for (const d of startable.slice(0, Math.max(0, 3 - running.length))) {
      put({ ...d, status: d.host === 'fuckingfast' ? 'resolving' : 'downloading', error: null })
    }
  }
  for (const d of running) {
    if (d.status === 'resolving') {
      put({ ...d, status: 'downloading', resolvedUrl: d.url + '?file', filename: nameFrom(d.url) + '.rar' })
      continue
    }
    if (d.url.includes('fail')) {
      put({ ...d, status: 'failed', error: 'HTTP 404 Not Found' })
      continue
    }
    const total = d.bytesTotal ?? 40_000_000 + (seq++ % 5) * 25_000_000
    if (d.url.includes('flaky') && !flakyDone.has(d.id) && d.bytesReceived > total / 3) {
      flakyDone.add(d.id)
      put({
        ...d,
        status: 'waiting',
        error: 'the connection closed after 13,421,773 of 40,000,000 bytes',
        nextRetryAt: new Date(Date.now() + 5000).toISOString(),
      })
      setTimeout(() => {
        const cur = downloads.get(d.id)
        if (cur?.status === 'waiting') put({ ...cur, status: 'queued', nextRetryAt: null })
      }, 5000)
      continue
    }
    const received = Math.min(total, d.bytesReceived + 1_500_000 + Math.random() * 2_000_000)
    put({
      ...d,
      filename: d.filename ?? nameFrom(d.url),
      bytesTotal: total,
      bytesReceived: received,
      resumable: true,
      status: received >= total ? 'done' : 'downloading',
    })
  }
}, 250)

// Pretend to connect. With `?demo` in the URL, start with the VPN up and a
// download in every state.
setTimeout(() => {
  if (new URLSearchParams(location.search).has('demo')) seedDemo()
  setConn({ state: 'connected', daemonVersion: '0.1.0 (mock)' })
  emit('downloads://snapshot', list())
  emit('vpn://status', vpn)
}, 600)

function seedDemo() {
  const now = Date.now()
  vpn = {
    state: 'up',
    server: '203.0.113.7:51820',
    lastHandshakeAt: new Date(now - 40_000).toISOString(),
    exitIp: '185.159.157.21',
    exitIpCheckedAt: new Date(now - 300_000).toISOString(),
    problems: [],
  }
  const base = {
    host: 'direct' as const,
    resolvedUrl: null,
    resumable: true,
    error: null,
    nextRetryAt: null,
  }
  const demo: Download[] = [
    { ...base, id: 'd1', url: 'https://releases.example.org/linux/distro-24.10-amd64.iso', filename: 'distro-24.10-amd64.iso', status: 'done', bytesReceived: 3_200_000_000, bytesTotal: 3_200_000_000, createdAt: new Date(now - 900_000).toISOString() },
    { ...base, id: 'd2', url: 'https://fuckingfast.co/k3j2h1g0#Game.part1.rar', host: 'fuckingfast', filename: 'Game.part1.rar', status: 'failed', bytesReceived: 0, bytesTotal: null, error: "the fuckingfast handler doesn't understand this page any more", createdAt: new Date(now - 600_000).toISOString() },
    { ...base, id: 'd3', url: 'https://mirror.example.net/pub/dataset-2026.tar.zst', filename: 'dataset-2026.tar.zst', status: 'waiting', bytesReceived: 412_000_000, bytesTotal: 1_900_000_000, error: 'HTTP 503 Service Unavailable', nextRetryAt: new Date(now + 40_000).toISOString(), createdAt: new Date(now - 300_000).toISOString() },
    { ...base, id: 'd4', url: 'https://cdn.example.com/files/talk-recording.mkv', filename: 'talk-recording.mkv', status: 'downloading', bytesReceived: 120_000_000, bytesTotal: 680_000_000, createdAt: new Date(now - 60_000).toISOString() },
    { ...base, id: 'd5', url: 'https://example.com/a/very/long/path/to/some-file-with-a-rather-long-name-v2.0.1-final.zip', filename: null, status: 'queued', bytesReceived: 0, bytesTotal: null, resumable: false, createdAt: new Date(now - 10_000).toISOString() },
  ]
  for (const d of demo) downloads.set(d.id, d)
}

export const mockBackend: Backend = {
  isMock: true,
  connectionGet: async () => {
    if (connection.kind === 'tcp') {
      const { token: _token, ...rest } = connection
      return rest
    }
    return connection
  },
  connectionState: async () => connState,
  connectionSet: async (c) => {
    connection = c
    setConn({ state: 'connecting' })
    await delay(400)
    const s: ConnectionState =
      c.kind === 'tcp' && !c.token
        ? { state: 'error', message: 'missing or wrong token' }
        : { state: 'connected', daemonVersion: '0.1.0 (mock)' }
    setConn(s)
    return s
  },
  downloadsList: async () => list(),
  downloadsAdd: async (urls) => {
    urls.forEach((u, index) => {
      let parsed: URL
      try {
        parsed = new URL(u)
      } catch {
        fail('invalid_url', `${JSON.stringify(u)} is not a valid URL`)
      }
      if (!['http:', 'https:'].includes(parsed.protocol)) fail('invalid_url', `${u} is not an http or https URL`)
      if (['127.0.0.1', 'localhost'].includes(parsed.hostname))
        fail('blocked_target', `${parsed.hostname} is a local address (URL ${index + 1})`)
    })
    return urls.map((url) => {
      const ff = new URL(url).hostname === 'fuckingfast.co'
      const d: Download = {
        id: crypto.randomUUID().replaceAll('-', ''),
        url,
        host: ff ? 'fuckingfast' : 'direct',
        resolvedUrl: ff ? null : url,
        filename: null,
        status: 'queued',
        bytesReceived: 0,
        bytesTotal: null,
        resumable: false,
        error: null,
        nextRetryAt: null,
        createdAt: new Date().toISOString(),
      }
      put(d)
      return d
    })
  },
  downloadCancel: async (id) => {
    const d = downloads.get(id) ?? fail('not_found', `no download ${id}`)
    if (['done', 'failed', 'canceled'].includes(d.status)) fail('conflict', `download is already ${d.status}`)
    const out: Download = { ...d, status: 'canceled', bytesReceived: 0, error: null, nextRetryAt: null }
    put(out)
    return out
  },
  downloadRetry: async (id) => {
    const d = downloads.get(id) ?? fail('not_found', `no download ${id}`)
    if (!['failed', 'canceled', 'waiting'].includes(d.status)) fail('conflict', `can't retry a download that is ${d.status}`)
    const out: Download = {
      ...d,
      status: 'queued',
      error: null,
      nextRetryAt: null,
      url: d.url.replace('fail', 'ok'),
      bytesReceived: d.status === 'canceled' ? 0 : d.bytesReceived,
    }
    put(out)
    return out
  },
  downloadRemove: async (id) => {
    if (!downloads.delete(id)) fail('not_found', `no download ${id}`)
    emit('downloads://remove', { id })
  },
  vpnStatus: async () => vpn,
  pickConfigFile: async () => '/home/you/Downloads/proton-jp-42.conf',
  vpnSetConfig: async () => {
    await delay(800)
    setVpn({ state: 'down', server: '203.0.113.7:51820', problems: [] })
    setTimeout(() => {
      const now = new Date().toISOString()
      setVpn({ state: 'up', lastHandshakeAt: now, exitIp: '185.159.157.21', exitIpCheckedAt: now })
    }, 1500)
    return vpn
  },
  vpnClearConfig: async () => {
    await delay(500)
    setVpn({ state: 'unconfigured', server: null, lastHandshakeAt: null, exitIp: null, exitIpCheckedAt: null })
    return vpn
  },
  updateCheck: async () => ({ version: '0.2.0', currentVersion: '0.1.0', notes: 'Mock update.' }),
  updateInstall: async () => {
    await delay(1000)
    fail('internal', 'the mock can’t install updates')
  },
  on: async (event, handler) => {
    const set = listeners.get(event) ?? new Set()
    set.add(handler as Handler)
    listeners.set(event, set)
    return () => set.delete(handler as Handler)
  },
}
