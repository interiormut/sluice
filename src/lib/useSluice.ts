import { useEffect, useMemo, useRef, useState } from 'react'

import type { Backend } from './backend'
import type { ConnectionState, Download, Vpn } from './types'

type Sample = { bytes: number; at: number; rate: number }

/** Live view of the daemon: downloads (newest first), VPN, connection. */
export function useSluice(backend: Backend) {
  const [byId, setById] = useState<Record<string, Download>>({})
  const [order, setOrder] = useState<string[]>([])
  const [vpn, setVpn] = useState<Vpn | null>(null)
  const [connection, setConnection] = useState<ConnectionState>({ state: 'connecting' })
  const samples = useRef(new Map<string, Sample>())
  const [, setTick] = useState(0)

  useEffect(() => {
    let alive = true
    const unlisten: Array<() => void> = []

    const snapshot = (list: Download[]) => {
      setById(Object.fromEntries(list.map((d) => [d.id, d])))
      setOrder(list.map((d) => d.id))
    }
    const upsert = (d: Download) => {
      const now = performance.now()
      const prev = samples.current.get(d.id)
      if (d.status === 'downloading' && prev && d.bytesReceived >= prev.bytes && now > prev.at) {
        const instant = ((d.bytesReceived - prev.bytes) * 1000) / (now - prev.at)
        const rate = prev.rate ? prev.rate * 0.7 + instant * 0.3 : instant
        samples.current.set(d.id, { bytes: d.bytesReceived, at: now, rate })
      } else {
        samples.current.set(d.id, { bytes: d.bytesReceived, at: now, rate: 0 })
      }
      setById((m) => ({ ...m, [d.id]: d }))
      // New entries go on top, like the daemon's newest-first order.
      setOrder((o) => (o.includes(d.id) ? o : [d.id, ...o]))
    }
    const remove = ({ id }: { id: string }) => {
      samples.current.delete(id)
      setById((m) => {
        const next = { ...m }
        delete next[id]
        return next
      })
      setOrder((o) => o.filter((x) => x !== id))
    }

    const subscribe = async () => {
      const subs = await Promise.all([
        backend.on('connection://state', setConnection),
        backend.on('downloads://snapshot', snapshot),
        backend.on('downloads://upsert', upsert),
        backend.on('downloads://remove', remove),
        backend.on('vpn://status', setVpn),
      ])
      if (!alive) {
        subs.forEach((u) => u())
        return
      }
      unlisten.push(...subs)
      // Catch up on anything sent before we listened.
      backend.connectionState().then((s) => alive && setConnection(s)).catch(() => {})
      backend.downloadsList().then((l) => alive && snapshot(l)).catch(() => {})
      backend.vpnStatus().then((v) => alive && setVpn(v)).catch(() => {})
    }
    void subscribe()

    // Re-render once a second for relative times and stalled speeds.
    const timer = setInterval(() => setTick((t) => t + 1), 1000)
    return () => {
      alive = false
      clearInterval(timer)
      unlisten.forEach((u) => u())
    }
  }, [backend])

  // After a reconnect, refresh everything.
  useEffect(() => {
    if (connection.state !== 'connected') return
    backend.downloadsList().then((list) => {
      setById(Object.fromEntries(list.map((d) => [d.id, d])))
      setOrder(list.map((d) => d.id))
    }).catch(() => {})
    backend.vpnStatus().then(setVpn).catch(() => {})
  }, [backend, connection.state])

  const downloads = useMemo(() => order.map((id) => byId[id]).filter(Boolean), [order, byId])

  /** Bytes per second, or 0 when stalled for over 3 s. */
  const speed = (id: string): number => {
    const s = samples.current.get(id)
    if (!s || performance.now() - s.at > 3000) return 0
    return s.rate
  }

  return { downloads, vpn, connection, speed }
}
