import { AlertTriangle, PlugZap, ShieldQuestion } from 'lucide-react'
import type { ReactNode } from 'react'

import { Button } from '@charlotte-ui/button'
import { cn } from '@charlotte-ui/utils'

import type { ConnectionState, Vpn } from '../lib/types'

function Banner({ tone, icon, children, action }: { tone: 'info' | 'warn' | 'danger'; icon: ReactNode; children: ReactNode; action?: ReactNode }) {
  return (
    <div
      role="status"
      className={cn(
        'flex items-start gap-3 rounded-xl border px-4 py-3 text-sm',
        tone === 'info' && 'border-border bg-muted/50',
        tone === 'warn' && 'border-amber-500/30 bg-amber-500/10',
        tone === 'danger' && 'border-destructive/30 bg-destructive/10',
      )}
    >
      <span className="mt-0.5 shrink-0">{icon}</span>
      <div className="min-w-0 flex-1 space-y-1">{children}</div>
      {action && <div className="shrink-0">{action}</div>}
    </div>
  )
}

export function ConnectionBanner({ state, onSettings }: { state: ConnectionState; onSettings: () => void }) {
  if (state.state === 'connected') return null
  const text =
    state.state === 'connecting'
      ? 'Connecting to the Sluice daemon…'
      : state.state === 'disconnected'
        ? 'Not connected to the Sluice daemon.'
        : state.message
  return (
    <Banner
      tone={state.state === 'error' ? 'danger' : 'info'}
      icon={<PlugZap className="size-4" aria-hidden />}
      action={
        <Button size="sm" variant="outline" onClick={onSettings}>
          Connection…
        </Button>
      }
    >
      <p className="whitespace-pre-line">{text}</p>
    </Banner>
  )
}

export function VpnBanner({ vpn, onOpen }: { vpn: Vpn | null; onOpen: () => void }) {
  if (!vpn || vpn.state === 'up') return null
  if (vpn.state === 'unconfigured') {
    return (
      <Banner
        tone="info"
        icon={<ShieldQuestion className="size-4" aria-hidden />}
        action={
          <Button size="sm" onClick={onOpen}>
            Set up VPN…
          </Button>
        }
      >
        <p className="font-medium">No WireGuard config yet</p>
        <p className="text-muted-foreground">Downloads you add will wait until the VPN is set up.</p>
      </Banner>
    )
  }
  if (vpn.state === 'down') {
    return (
      <Banner tone="warn" icon={<AlertTriangle className="size-4" aria-hidden />}>
        <p className="font-medium">The tunnel has no recent handshake</p>
        <p className="text-muted-foreground">Downloads keep retrying on their own until it's back.</p>
      </Banner>
    )
  }
  return (
    <Banner
      tone="danger"
      icon={<AlertTriangle className="size-4" aria-hidden />}
      action={
        <Button size="sm" variant="outline" onClick={onOpen}>
          Details
        </Button>
      }
    >
      <p className="font-medium">VPN self-check failed: downloads are stopped</p>
      <ul className="list-disc pl-5 text-muted-foreground">
        {vpn.problems.slice(0, 3).map((p) => (
          <li key={p}>{p}</li>
        ))}
        {vpn.problems.length > 3 && <li>and {vpn.problems.length - 3} more</li>}
      </ul>
    </Banner>
  )
}
