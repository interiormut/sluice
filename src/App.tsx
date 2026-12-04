import { Moon, Network, Settings, Shield, Sun } from 'lucide-react'
import { useEffect, useState } from 'react'

import { DropdownMenu, DropdownMenuContent, DropdownMenuItem, DropdownMenuTrigger } from '@charlotte-ui/dropdown-menu'

import { ConnectionBanner, VpnBanner } from './components/Banners'
import { ConnectionDialog } from './components/ConnectionDialog'
import { DownloadList } from './components/DownloadList'
import { PasteBox } from './components/PasteBox'
import { UpdateButton } from './components/UpdateButton'
import { VpnDialog } from './components/VpnDialog'
import { VpnPill } from './components/VpnPill'
import type { Backend } from './lib/backend'
import { useSluice } from './lib/useSluice'

function useDarkMode(): [boolean, (v: boolean) => void] {
  const media = window.matchMedia('(prefers-color-scheme: dark)')
  const [dark, setDark] = useState(() => {
    const saved = localStorage.getItem('sluice.theme')
    return saved ? saved === 'dark' : media.matches
  })
  useEffect(() => {
    document.documentElement.classList.toggle('dark', dark)
  }, [dark])
  return [
    dark,
    (v) => {
      localStorage.setItem('sluice.theme', v ? 'dark' : 'light')
      setDark(v)
    },
  ]
}

export default function App({ backend }: { backend: Backend }) {
  const { downloads, vpn, connection, speed } = useSluice(backend)
  const [vpnOpen, setVpnOpen] = useState(false)
  const [connOpen, setConnOpen] = useState(false)
  const [dark, setDark] = useDarkMode()

  return (
    <div className="min-h-svh bg-background text-foreground">
      <header className="sticky top-0 z-10 border-b border-border bg-background/80 backdrop-blur">
        <div className="mx-auto flex max-w-5xl items-center gap-3 px-6 py-3">
          <h1 className="text-lg font-semibold tracking-tight">Sluice</h1>
          {backend.isMock && <span className="rounded bg-amber-500/20 px-1.5 py-0.5 text-xs text-amber-700 dark:text-amber-300">mock</span>}
          <div className="ml-auto flex items-center gap-2">
            <UpdateButton backend={backend} />
            <VpnPill vpn={vpn} onClick={() => setVpnOpen(true)} />
            <DropdownMenu>
              <DropdownMenuTrigger variant="ghost" size="icon-sm" aria-label="Settings">
                <Settings aria-hidden />
              </DropdownMenuTrigger>
              <DropdownMenuContent align="end">
                <DropdownMenuItem onSelect={() => setVpnOpen(true)}>
                  <Shield aria-hidden />
                  VPN…
                </DropdownMenuItem>
                <DropdownMenuItem onSelect={() => setConnOpen(true)}>
                  <Network aria-hidden />
                  Connection…
                </DropdownMenuItem>
                <DropdownMenuItem onSelect={() => setDark(!dark)}>
                  {dark ? <Sun aria-hidden /> : <Moon aria-hidden />}
                  {dark ? 'Light mode' : 'Dark mode'}
                </DropdownMenuItem>
              </DropdownMenuContent>
            </DropdownMenu>
          </div>
        </div>
      </header>
      <main className="mx-auto max-w-5xl space-y-5 px-6 py-6">
        <ConnectionBanner state={connection} onSettings={() => setConnOpen(true)} />
        {connection.state === 'connected' && <VpnBanner vpn={vpn} onOpen={() => setVpnOpen(true)} />}
        <PasteBox backend={backend} disabled={connection.state !== 'connected'} />
        <DownloadList downloads={downloads} speed={speed} backend={backend} />
      </main>
      <VpnDialog open={vpnOpen} onOpenChange={setVpnOpen} vpn={vpn} backend={backend} />
      {/* Remounted on each open, so it starts fresh. */}
      <ConnectionDialog key={connOpen ? 'open' : 'closed'} open={connOpen} onOpenChange={setConnOpen} backend={backend} state={connection} />
    </div>
  )
}
