import { ShieldAlert, ShieldCheck, ShieldOff, ShieldQuestion } from 'lucide-react'

import { cn } from '@charlotte-ui/utils'

import type { Vpn } from '../lib/types'

const LOOK = {
  up: { label: 'VPN up', icon: ShieldCheck, cls: 'bg-emerald-500/15 text-emerald-700 dark:text-emerald-300' },
  down: { label: 'VPN down', icon: ShieldOff, cls: 'bg-amber-500/15 text-amber-700 dark:text-amber-300' },
  unconfigured: { label: 'No VPN config', icon: ShieldQuestion, cls: 'bg-muted text-muted-foreground' },
  unsafe: { label: 'VPN unsafe', icon: ShieldAlert, cls: 'bg-destructive/15 text-destructive' },
} as const

export function VpnPill({ vpn, onClick }: { vpn: Vpn | null; onClick: () => void }) {
  const look = vpn ? LOOK[vpn.state] : { label: 'VPN …', icon: ShieldQuestion, cls: 'bg-muted text-muted-foreground' }
  const Icon = look.icon
  return (
    <button
      type="button"
      onClick={onClick}
      className={cn(
        'inline-flex items-center gap-1.5 rounded-full px-3 py-1 text-sm font-medium transition-opacity hover:opacity-80 focus-visible:ring-2 focus-visible:ring-ring focus-visible:outline-none',
        look.cls,
      )}
      title={vpn?.exitIp ? `Exit IP ${vpn.exitIp}` : undefined}
    >
      <Icon className="size-4" aria-hidden />
      {look.label}
    </button>
  )
}
