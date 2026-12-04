import { Button } from '@charlotte-ui/button'
import {
  Card,
  CardContent,
  CardDescription,
  CardFooter,
  CardHeader,
  CardTitle,
} from '@charlotte-ui/card'
import { Switch } from '@charlotte-ui/switch'
import { useState } from 'react'

export default function App() {
  const [dark, setDark] = useState(false)

  return (
    <div className={dark ? 'dark' : undefined}>
      <main className="flex min-h-svh items-center justify-center bg-background p-6 text-foreground">
        <Card className="w-full max-w-sm">
          <CardHeader>
            <CardTitle>Sluice</CardTitle>
            <CardDescription>Vite + React + Charlotte UI</CardDescription>
          </CardHeader>
          <CardContent className="flex items-center justify-between">
            <span>Dark mode</span>
            <Switch checked={dark} onCheckedChange={setDark} />
          </CardContent>
          <CardFooter className="gap-2">
            <Button>Download</Button>
            <Button variant="outline">Cancel</Button>
          </CardFooter>
        </Card>
      </main>
    </div>
  )
}
