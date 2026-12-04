import tailwindcss from '@tailwindcss/vite'
import react from '@vitejs/plugin-react'
import { defineConfig } from 'vite'

// https://vite.dev/config/
// The webview never calls the daemon itself: Tauri's Rust side does.
export default defineConfig({
  plugins: [react(), tailwindcss()],
  // Keep Rust compile errors visible in the terminal.
  clearScreen: false,
  server: {
    // tauri.conf.json's devUrl points at this port.
    port: 5173,
    strictPort: true,
    watch: { ignored: ['**/src-tauri/**'] },
  },
})
