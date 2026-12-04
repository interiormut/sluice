import { useEffect, useState } from 'react'

import { Button } from '@charlotte-ui/button'
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from '@charlotte-ui/dialog'
import { Input } from '@charlotte-ui/input'
import { Label } from '@charlotte-ui/label'
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from '@charlotte-ui/select'

import type { Backend } from '../lib/backend'
import type { Connection, ConnectionState } from '../lib/types'
import { DEFAULT_SOCKET, errorMessage } from '../lib/types'

export function ConnectionDialog({
  open,
  onOpenChange,
  backend,
  state,
}: {
  open: boolean
  onOpenChange: (open: boolean) => void
  backend: Backend
  state: ConnectionState
}) {
  const [kind, setKind] = useState<'unix' | 'tcp'>('unix')
  const [path, setPath] = useState(DEFAULT_SOCKET)
  const [host, setHost] = useState('127.0.0.1')
  const [port, setPort] = useState('7878')
  const [token, setToken] = useState('')
  const [busy, setBusy] = useState(false)
  const [result, setResult] = useState<string | null>(null)

  useEffect(() => {
    if (!open) return
    backend
      .connectionGet()
      .then((c) => {
        setKind(c.kind)
        if (c.kind === 'unix') setPath(c.path)
        else {
          setHost(c.host)
          setPort(String(c.port))
        }
      })
      .catch(() => {})
  }, [open, backend])

  const portNumber = Number(port)
  const valid =
    kind === 'unix' ? path.trim().startsWith('/') : host.trim() !== '' && Number.isInteger(portNumber) && portNumber > 0 && portNumber < 65536

  const save = async () => {
    const c: Connection =
      kind === 'unix'
        ? { kind, path: path.trim() }
        : { kind, host: host.trim(), port: portNumber, ...(token ? { token } : {}) }
    setBusy(true)
    setResult(null)
    try {
      const s = await backend.connectionSet(c)
      if (s.state === 'connected') onOpenChange(false)
      else setResult(s.state === 'error' ? s.message : `State: ${s.state}`)
    } catch (e) {
      setResult(errorMessage(e))
    } finally {
      setBusy(false)
    }
  }

  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent>
        <DialogHeader>
          <DialogTitle>Connection</DialogTitle>
          <DialogDescription>
            {state.state === 'connected' ? `Connected to sluiced ${state.daemonVersion}.` : 'How the app reaches the Sluice daemon.'}
          </DialogDescription>
        </DialogHeader>
        <div className="space-y-4">
          <div className="space-y-2">
            <Label htmlFor="conn-kind">Transport</Label>
            <Select value={kind} onValueChange={(v) => setKind(v as 'unix' | 'tcp')}>
              <SelectTrigger id="conn-kind" className="w-full">
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                <SelectItem value="unix">Unix socket (this computer, or forwarded over SSH)</SelectItem>
                <SelectItem value="tcp">TCP with a token</SelectItem>
              </SelectContent>
            </Select>
          </div>
          {kind === 'unix' ? (
            <Input
              id="conn-path"
              label="Socket path"
              value={path}
              onChange={setPath}
              hint={`Default: ${DEFAULT_SOCKET}`}
              validate={(v) => (v.trim().startsWith('/') ? null : 'Must be an absolute path')}
            />
          ) : (
            <>
              <div className="grid grid-cols-[1fr_7rem] gap-3">
                <Input id="conn-host" label="Host" value={host} onChange={setHost} />
                <Input id="conn-port" label="Port" value={port} onChange={setPort} validate={(v) => (/^\d+$/.test(v) ? null : 'A number')} />
              </div>
              <Input
                id="conn-token"
                label="Token"
                type="password"
                value={token}
                onChange={setToken}
                autoComplete="off"
                hint="Stored in the system keyring. Leave empty to keep the saved one."
              />
            </>
          )}
          {result && (
            <p role="alert" className="text-sm whitespace-pre-line text-destructive">
              {result}
            </p>
          )}
        </div>
        <DialogFooter>
          <Button onClick={save} disabled={!valid || busy} loading={busy} loadingText="Connecting">
            Save and connect
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  )
}
