import { StrictMode } from 'react'
import { createRoot } from 'react-dom/client'

import App from './App.tsx'
import './index.css'
import type { Backend } from './lib/backend'
import { inTauri } from './lib/backend'

// In the app, talk to Tauri. In a plain browser (`bun run dev`), use the mock
// so the UI can be worked on without the daemon.
async function backend(): Promise<Backend> {
  if (inTauri()) return (await import('./lib/tauri')).tauriBackend
  return (await import('./lib/mock')).mockBackend
}

backend().then((b) =>
  createRoot(document.getElementById('root')!).render(
    <StrictMode>
      <App backend={b} />
    </StrictMode>,
  ),
)
