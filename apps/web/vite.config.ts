import tailwindcss from '@tailwindcss/vite'
import react from '@vitejs/plugin-react'
import { defineConfig } from 'vite'

export default defineConfig({
  plugins: [react(), tailwindcss()],
  server: {
    host: '127.0.0.1',
    hmr: false,
    proxy: process.env.AGENTDROME_API ? { '/api': process.env.AGENTDROME_API } : undefined,
  },
})
