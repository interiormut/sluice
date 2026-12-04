// Mirrors crates/proto (docs/api.md, layer 2). Keep in step with the Rust types.

export type DownloadStatus =
  | 'queued'
  | 'resolving'
  | 'downloading'
  | 'waiting'
  | 'done'
  | 'failed'
  | 'canceled'

export type Download = {
  id: string
  url: string
  host: 'direct' | 'fuckingfast'
  resolvedUrl: string | null
  filename: string | null
  status: DownloadStatus
  bytesReceived: number
  bytesTotal: number | null
  resumable: boolean
  error: string | null
  nextRetryAt: string | null
  createdAt: string
}

export type VpnState = 'unconfigured' | 'up' | 'down' | 'unsafe'

export type Vpn = {
  state: VpnState
  server: string | null
  lastHandshakeAt: string | null
  exitIp: string | null
  exitIpCheckedAt: string | null
  problems: string[]
}

export type Connection =
  | { kind: 'unix'; path: string }
  | { kind: 'tcp'; host: string; port: number; token?: string }

export type ConnectionState =
  | { state: 'disconnected' }
  | { state: 'connecting' }
  | { state: 'connected'; daemonVersion: string }
  | { state: 'error'; message: string }

export type CommandErrorCode =
  | 'invalid_url'
  | 'blocked_target'
  | 'not_found'
  | 'conflict'
  | 'unauthorized'
  | 'internal'
  | 'daemon_unreachable'
  | 'auth_canceled'
  | 'invalid_config'

export type CommandError = { code: CommandErrorCode; message: string }

export type UpdateInfo = { version: string; currentVersion: string; notes: string | null }

export const DEFAULT_SOCKET = '/run/sluiced/sluiced.sock'

export function isCommandError(e: unknown): e is CommandError {
  return typeof e === 'object' && e !== null && 'code' in e && 'message' in e
}

export function errorMessage(e: unknown): string {
  if (isCommandError(e)) return e.message
  if (e instanceof Error) return e.message
  return String(e)
}

export function isFinished(s: DownloadStatus): boolean {
  return s === 'done' || s === 'failed' || s === 'canceled'
}
