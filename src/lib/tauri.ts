import { invoke } from '@tauri-apps/api/core'
import { listen } from '@tauri-apps/api/event'
import { open } from '@tauri-apps/plugin-dialog'

import type { Backend } from './backend'

export const tauriBackend: Backend = {
  isMock: false,
  connectionGet: () => invoke('connection_get'),
  connectionState: () => invoke('connection_state'),
  connectionSet: (connection) => invoke('connection_set', { connection }),
  downloadsList: () => invoke('downloads_list'),
  downloadsAdd: (urls) => invoke('downloads_add', { urls }),
  downloadCancel: (id) => invoke('download_cancel', { id }),
  downloadRetry: (id) => invoke('download_retry', { id }),
  downloadRemove: (id) => invoke('download_remove', { id }),
  vpnStatus: () => invoke('vpn_status'),
  pickConfigFile: async () => {
    const picked = await open({
      title: 'Choose a WireGuard config',
      multiple: false,
      directory: false,
      filters: [{ name: 'WireGuard config', extensions: ['conf'] }],
    })
    return typeof picked === 'string' ? picked : null
  },
  vpnSetConfig: (path) => invoke('vpn_set_config', { path }),
  vpnClearConfig: () => invoke('vpn_clear_config'),
  updateCheck: () => invoke('update_check'),
  updateInstall: () => invoke('update_install'),
  on: (event, handler) => listen(event, (e) => handler(e.payload as never)),
}
