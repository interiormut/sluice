const UNITS = ['B', 'KB', 'MB', 'GB', 'TB']

export function bytes(n: number): string {
  let i = 0
  let v = n
  while (v >= 1000 && i < UNITS.length - 1) {
    v /= 1000
    i++
  }
  return `${v >= 100 || i === 0 ? Math.round(v) : v.toFixed(1)} ${UNITS[i]}`
}

export function rate(bytesPerSecond: number): string {
  return `${bytes(bytesPerSecond)}/s`
}

export function duration(seconds: number): string {
  if (!Number.isFinite(seconds) || seconds < 0) return ''
  const s = Math.round(seconds)
  if (s < 60) return `${s}s`
  const m = Math.floor(s / 60)
  if (m < 60) return `${m}m ${s % 60}s`
  const h = Math.floor(m / 60)
  return `${h}h ${m % 60}m`
}

/** "12s ago", "in 4m 10s". */
export function relative(iso: string, now = Date.now()): string {
  const diff = (Date.parse(iso) - now) / 1000
  if (Number.isNaN(diff)) return ''
  if (Math.abs(diff) < 2) return 'just now'
  return diff > 0 ? `in ${duration(diff)}` : `${duration(-diff)} ago`
}

/** Splits pasted text into candidate URLs: one per line or whitespace-separated. */
export function splitUrls(text: string): string[] {
  return text
    .split(/\s+/)
    .map((s) => s.trim())
    .filter(Boolean)
}
