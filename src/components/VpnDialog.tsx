import { FileUp, Trash2 } from 'lucide-react'
import { useState } from 'react'

import { Button } from '@charlotte-ui/button'
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from '@charlotte-ui/dialog'

import type { Backend } from '../lib/backend'
import { relative } from '../lib/format'
import type { Vpn } from '../lib/types'
import { isCommandError } from '../lib/types'

const STATE_TEXT: Record<Vpn['state'], string> = {
  up: 'Up: downloads go through the tunnel.',
  down: 'Down: no recent handshake. Downloads retry until it’s back.',
  unconfigured: 'Not set up: choose the WireGuard .conf file from your VPN provider.',
  unsafe: 'Unsafe: the namespace self-check failed, so downloads are stopped.',
}

function Field({ label, children }: { label: string; children: React.ReactNode }) {
  return (
    <div className="flex justify-between gap-4 py-1.5 text-sm">
      <dt className="text-muted-foreground">{label}</dt>
      <dd className="text-right font-mono break-all">{children}</dd>
    </div>
  )
}

export function VpnDialog({
  open,
  onOpenChange,
  vpn,
  backend,
}: {
  open: boolean
  onOpenChange: (open: boolean) => void
  vpn: Vpn | null
  backend: Backend
}) {
  const [busy, setBusy] = useState<'set' | 'clear' | null>(null)
  const [error, setError] = useState<string | null>(null)
  const [confirmClear, setConfirmClear] = useState(false)

  const act = async (kind: 'set' | 'clear') => {
    setError(null)
    let path: string | null = null
    if (kind === 'set') {
      path = await backend.pickConfigFile()
      if (!path) return
    }
    setBusy(kind)
    try {
      if (kind === 'set') await backend.vpnSetConfig(path!)
      else await backend.vpnClearConfig()
      setConfirmClear(false)
    } catch (e) {
      // A dismissed password prompt isn't an error worth showing.
      if (!(isCommandError(e) && e.code === 'auth_canceled')) {
        setError(isCommandError(e) && e.code === 'invalid_config' ? `This config can't be used:\n${e.message}` : String(isCommandError(e) ? e.message : e))
      }
    } finally {
      setBusy(null)
    }
  }

  const configured = vpn && vpn.state !== 'unconfigured'
  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent>
        <DialogHeader>
          <DialogTitle>VPN</DialogTitle>
          <DialogDescription>{vpn ? STATE_TEXT[vpn.state] : 'Waiting for the daemon…'}</DialogDescription>
        </DialogHeader>
        {vpn && configured && (
          <dl className="divide-y divide-border">
            <Field label="Server">{vpn.server ?? '—'}</Field>
            <Field label="Last handshake">{vpn.lastHandshakeAt ? relative(vpn.lastHandshakeAt) : 'never'}</Field>
            <Field label="Exit IP">
              {vpn.exitIp ?? '—'}
              {vpn.exitIpCheckedAt && <span className="block text-xs text-muted-foreground">checked {relative(vpn.exitIpCheckedAt)}</span>}
            </Field>
          </dl>
        )}
        {vpn && vpn.problems.length > 0 && (
          <ul className="list-disc space-y-1 rounded-lg bg-destructive/10 py-2 pr-3 pl-7 text-sm text-destructive">
            {vpn.problems.map((p) => (
              <li key={p}>{p}</li>
            ))}
          </ul>
        )}
        <p className="text-xs text-muted-foreground">
          Changing the config asks for your password: it's written to /etc/sluice as root, and the VPN restarts. Only
          WireGuard files without PreUp/PostUp hooks are accepted.
        </p>
        {error && (
          <p role="alert" className="text-sm whitespace-pre-line text-destructive">
            {error}
          </p>
        )}
        <DialogFooter className="gap-2">
          {configured &&
            (confirmClear ? (
              <Button variant="destructive" onClick={() => act('clear')} loading={busy === 'clear'} disabled={busy !== null}>
                Really remove?
              </Button>
            ) : (
              <Button variant="outline" onClick={() => setConfirmClear(true)} disabled={busy !== null}>
                <Trash2 aria-hidden />
                Remove config
              </Button>
            ))}
          <Button onClick={() => act('set')} loading={busy === 'set'} loadingText="Applying" disabled={busy !== null}>
            <FileUp aria-hidden />
            {configured ? 'Replace config…' : 'Choose config file…'}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  )
}
