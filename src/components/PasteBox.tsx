import { Plus } from 'lucide-react'
import { useState } from 'react'

import { Button } from '@charlotte-ui/button'
import { Textarea } from '@charlotte-ui/textarea'

import type { Backend } from '../lib/backend'
import { splitUrls } from '../lib/format'
import { errorMessage } from '../lib/types'

export function PasteBox({ backend, disabled }: { backend: Backend; disabled: boolean }) {
  const [text, setText] = useState('')
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState<string | null>(null)
  const urls = splitUrls(text)

  const add = async () => {
    if (urls.length === 0) return
    setBusy(true)
    setError(null)
    try {
      await backend.downloadsAdd(urls)
      setText('')
    } catch (e) {
      setError(errorMessage(e))
    } finally {
      setBusy(false)
    }
  }

  return (
    <section aria-label="Add downloads" className="space-y-2">
      <Textarea
        value={text}
        onChange={(e) => {
          setText(e.target.value)
          setError(null)
        }}
        onKeyDown={(e) => {
          if (e.key === 'Enter' && (e.ctrlKey || e.metaKey)) void add()
        }}
        placeholder="Paste links here, one per line"
        rows={4}
        spellCheck={false}
        className="font-mono text-sm"
        aria-invalid={error ? true : undefined}
      />
      <div className="flex items-center justify-between gap-3">
        <p className={error ? 'text-sm text-destructive' : 'text-sm text-muted-foreground'} role={error ? 'alert' : undefined}>
          {error ?? (urls.length === 0 ? 'Ctrl+Enter adds them.' : `${urls.length} link${urls.length === 1 ? '' : 's'}`)}
        </p>
        <Button onClick={add} disabled={disabled || urls.length === 0} loading={busy} loadingText="Adding">
          <Plus aria-hidden />
          Add
        </Button>
      </div>
    </section>
  )
}
