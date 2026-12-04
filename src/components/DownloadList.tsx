import { Download as DownloadIcon, RotateCw, Trash2, X } from 'lucide-react'
import { useState } from 'react'

import { Button } from '@charlotte-ui/button'
import { Table, TableBody, TableCell, TableEmpty, TableHead, TableHeader, TableRow, TableRowActions } from '@charlotte-ui/table'
import { cn } from '@charlotte-ui/utils'

import type { Backend } from '../lib/backend'
import { bytes, duration, rate, relative } from '../lib/format'
import type { Download, DownloadStatus } from '../lib/types'
import { errorMessage, isFinished } from '../lib/types'

const STATUS: Record<DownloadStatus, { label: string; cls: string }> = {
  queued: { label: 'Queued', cls: 'bg-muted text-muted-foreground' },
  resolving: { label: 'Resolving', cls: 'bg-sky-500/15 text-sky-700 dark:text-sky-300' },
  downloading: { label: 'Downloading', cls: 'bg-sky-500/15 text-sky-700 dark:text-sky-300' },
  waiting: { label: 'Waiting', cls: 'bg-amber-500/15 text-amber-700 dark:text-amber-300' },
  done: { label: 'Done', cls: 'bg-emerald-500/15 text-emerald-700 dark:text-emerald-300' },
  failed: { label: 'Failed', cls: 'bg-destructive/15 text-destructive' },
  canceled: { label: 'Canceled', cls: 'bg-muted text-muted-foreground' },
}

function hostOf(url: string): string {
  try {
    return new URL(url).hostname
  } catch {
    return url
  }
}

function Progress({ d, speed }: { d: Download; speed: number }) {
  const pct = d.bytesTotal ? Math.min(100, (d.bytesReceived / d.bytesTotal) * 100) : null
  const active = d.status === 'downloading'
  const parts = [
    d.bytesTotal ? `${bytes(d.bytesReceived)} of ${bytes(d.bytesTotal)}` : d.bytesReceived ? bytes(d.bytesReceived) : null,
    active && speed > 0 ? rate(speed) : null,
    active && speed > 0 && d.bytesTotal ? `${duration((d.bytesTotal - d.bytesReceived) / speed)} left` : null,
  ].filter(Boolean)
  return (
    <div className="min-w-40 space-y-1">
      <div
        className="h-1.5 overflow-hidden rounded-full bg-muted"
        role="progressbar"
        aria-valuemin={0}
        aria-valuemax={100}
        aria-valuenow={pct === null ? undefined : Math.round(pct)}
      >
        <div
          className={cn(
            'h-full rounded-full transition-[width] duration-300',
            d.status === 'done' ? 'bg-emerald-500' : d.status === 'failed' ? 'bg-destructive' : 'bg-primary',
            pct === null && active && 'w-1/3 animate-pulse',
          )}
          // Unknown size: a pulsing third while active, otherwise empty.
          style={pct !== null ? { width: `${pct}%` } : active ? undefined : { width: 0 }}
        />
      </div>
      <p className="text-xs text-muted-foreground tabular-nums">{parts.join(' · ') || ' '}</p>
    </div>
  )
}

function Row({ d, speed, backend }: { d: Download; speed: number; backend: Backend }) {
  const [error, setError] = useState<string | null>(null)
  const run = (f: () => Promise<unknown>) => () => {
    setError(null)
    f().catch((e) => setError(errorMessage(e)))
  }
  const st = STATUS[d.status]
  const detail =
    error ??
    (d.status === 'waiting' && d.nextRetryAt
      ? `${d.error ?? 'Waiting'}. Retrying ${relative(d.nextRetryAt)}.`
      : d.status === 'waiting' || d.status === 'failed'
        ? d.error
        : null)
  return (
    <TableRow>
      <TableCell className="max-w-0 w-full">
        <p className="truncate font-medium" title={d.filename ?? d.url}>
          {d.filename ?? d.url}
        </p>
        <p className="truncate text-xs text-muted-foreground" title={d.url}>
          {d.host === 'fuckingfast' ? 'fuckingfast · ' : ''}
          {hostOf(d.url)}
        </p>
        {detail && (
          <p className={cn('mt-1 text-xs', d.status === 'failed' || error ? 'text-destructive' : 'text-amber-700 dark:text-amber-300')}>
            {detail}
          </p>
        )}
      </TableCell>
      <TableCell>
        <Progress d={d} speed={speed} />
      </TableCell>
      <TableCell>
        <span className={cn('inline-flex rounded-full px-2 py-0.5 text-xs font-medium whitespace-nowrap', st.cls)}>{st.label}</span>
      </TableCell>
      <TableCell align="end">
        <TableRowActions>
          {(d.status === 'failed' || d.status === 'canceled' || d.status === 'waiting') && (
            <Button size="icon-sm" variant="ghost" aria-label={d.status === 'waiting' ? 'Retry now' : 'Retry'} title={d.status === 'waiting' ? 'Retry now' : 'Retry'} onClick={run(() => backend.downloadRetry(d.id))}>
              <RotateCw aria-hidden />
            </Button>
          )}
          {!isFinished(d.status) && (
            <Button size="icon-sm" variant="ghost" aria-label="Cancel" title="Cancel" onClick={run(() => backend.downloadCancel(d.id))}>
              <X aria-hidden />
            </Button>
          )}
          <Button
            size="icon-sm"
            variant="ghost"
            aria-label="Remove from list"
            title={d.status === 'done' ? 'Remove from list (the file stays)' : 'Remove from list'}
            onClick={run(() => backend.downloadRemove(d.id))}
          >
            <Trash2 aria-hidden />
          </Button>
        </TableRowActions>
      </TableCell>
    </TableRow>
  )
}

export function DownloadList({ downloads, speed, backend }: { downloads: Download[]; speed: (id: string) => number; backend: Backend }) {
  const active = downloads.filter((d) => !isFinished(d.status)).length
  const finished = downloads.filter((d) => d.status === 'done' || d.status === 'canceled')
  const clear = () => {
    finished.forEach((d) => void backend.downloadRemove(d.id).catch(() => {}))
  }
  return (
    <section aria-label="Downloads" className="space-y-2">
      <div className="flex items-center justify-between">
        <h2 className="text-sm font-medium text-muted-foreground">
          {downloads.length === 0 ? 'Downloads' : `Downloads · ${active} active`}
        </h2>
        {finished.length > 0 && (
          <Button size="sm" variant="ghost" onClick={clear}>
            Clear finished
          </Button>
        )}
      </div>
      <Table density="default">
        <TableHeader>
          <TableRow>
            <TableHead>File</TableHead>
            <TableHead>Progress</TableHead>
            <TableHead>Status</TableHead>
            <TableHead align="end">
              <span className="sr-only">Actions</span>
            </TableHead>
          </TableRow>
        </TableHeader>
        <TableBody>
          {downloads.length === 0 ? (
            <TableEmpty
              colSpan={4}
              icon={<DownloadIcon aria-hidden />}
              title="Nothing here yet"
              description="Paste some links above. Files are saved by the daemon, through the VPN only."
            />
          ) : (
            downloads.map((d) => <Row key={d.id} d={d} speed={speed(d.id)} backend={backend} />)
          )}
        </TableBody>
      </Table>
    </section>
  )
}
