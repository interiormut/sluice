import { ArrowUpCircle } from 'lucide-react'
import { useEffect, useState } from 'react'

import { Button } from '@charlotte-ui/button'
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from '@charlotte-ui/dialog'

import type { Backend } from '../lib/backend'
import type { UpdateInfo } from '../lib/types'
import { errorMessage, isCommandError } from '../lib/types'

const DAY = 24 * 60 * 60 * 1000

/** Checks at start-up and every 24 hours; shows a button when there's a release. */
export function UpdateButton({ backend }: { backend: Backend }) {
  const [update, setUpdate] = useState<UpdateInfo | null>(null)
  const [open, setOpen] = useState(false)
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState<string | null>(null)

  useEffect(() => {
    const check = () => backend.updateCheck().then(setUpdate).catch(() => {})
    void check()
    const t = setInterval(check, DAY)
    return () => clearInterval(t)
  }, [backend])

  if (!update) return null

  const install = async () => {
    setBusy(true)
    setError(null)
    try {
      await backend.updateInstall()
    } catch (e) {
      if (!(isCommandError(e) && e.code === 'auth_canceled')) setError(errorMessage(e))
      else
        setError(
          'The password prompt was dismissed, so the daemon side wasn’t updated. Click “Update now” again, or run sudo sluicectl update.',
        )
    } finally {
      setBusy(false)
    }
  }

  return (
    <>
      <Button size="sm" variant="secondary" onClick={() => setOpen(true)}>
        <ArrowUpCircle aria-hidden />
        Update to {update.version}
      </Button>
      <Dialog open={open} onOpenChange={setOpen}>
        <DialogContent>
          <DialogHeader>
            <DialogTitle>Update Sluice to {update.version}</DialogTitle>
            <DialogDescription>
              You have {update.currentVersion}. The app updates first, then the daemon, which asks for your password once.
              Downloads continue after the restart.
            </DialogDescription>
          </DialogHeader>
          {update.notes && <p className="max-h-48 overflow-auto text-sm whitespace-pre-line">{update.notes}</p>}
          {error && (
            <p role="alert" className="text-sm text-destructive">
              {error}
            </p>
          )}
          <DialogFooter>
            <Button onClick={install} loading={busy} loadingText="Updating">
              Update now
            </Button>
          </DialogFooter>
        </DialogContent>
      </Dialog>
    </>
  )
}
