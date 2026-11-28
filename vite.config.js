// ChillPDF front-end build. Author: Jorge Maravilla
import { defineConfig } from 'vite';

export default defineConfig({
  clearScreen: false,
  server: {
    port: 5173,
    strictPort: true,
    proxy: { '/api': 'http://127.0.0.1:8787' },
  },
  build: {
    target: ['es2021', 'chrome100', 'safari15'],
    outDir: 'dist',
    emptyOutDir: true,
    chunkSizeWarningLimit: 1500,
  },
  envPrefix: ['VITE_', 'TAURI_'],
});
