// The layer-2 surface the UI uses. The real one calls Tauri; the mock lets
// the UI run in a plain browser (`bun run dev`).

import type { Connection, ConnectionState, Download, UpdateInfo, Vpn } from './types'

export type Events = {
  'connection://state': ConnectionState
  'downloads://snapshot': Download[]
  'downloads://upsert': Download
  'downloads://remove': { id: string }
  'vpn://status': Vpn
}

export type Unlisten = () => void

export interface Backend {
  readonly isMock: boolean
  connectionGet(): Promise<Connection>
  connectionState(): Promise<ConnectionState>
  connectionSet(connection: Connection): Promise<ConnectionState>
  downloadsList(): Promise<Download[]>
  downloadsAdd(urls: string[]): Promise<Download[]>
  downloadCancel(id: string): Promise<Download>
  downloadRetry(id: string): Promise<Download>
  downloadRemove(id: string): Promise<void>
  vpnStatus(): Promise<Vpn>
  /** Asks for a WireGuard `.conf` file. `null` if the user cancels. */
  pickConfigFile(): Promise<string | null>
  vpnSetConfig(path: string): Promise<Vpn>
  vpnClearConfig(): Promise<Vpn>
  updateCheck(): Promise<UpdateInfo | null>
  updateInstall(): Promise<void>
  on<K extends keyof Events>(event: K, handler: (payload: Events[K]) => void): Promise<Unlisten>
}

export function inTauri(): boolean {
  return typeof window !== 'undefined' && '__TAURI_INTERNALS__' in window
}
