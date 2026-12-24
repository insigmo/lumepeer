import { resolve } from 'node:path';

import { defineConfig } from 'vite';

import { guestPage } from './vite.guest-page';

// The page of the application for phones (ADR 0202): the view window's own,
// as in a browser, over the guest core in `apps/mobile/src-tauri`. Tauri
// serves it from inside the application and sets its content policy.
const root = import.meta.dirname;
const adapter = resolve(root, 'src/web/tauri.ts');

export default defineConfig({
  root,
  base: './',
  clearScreen: false,
  plugins: [guestPage({ outDir: 'dist-mobile', head: '', script: '/src/mobile/main.ts' })],
  resolve: {
    alias: {
      '@tauri-apps/api/core': adapter,
      '@tauri-apps/api/window': adapter,
    },
  },
  build: {
    outDir: 'dist-mobile',
    emptyOutDir: true,
    target: 'es2022',
    // As in `vite.web.config.ts`: the audio worklet has to be a file.
    assetsInlineLimit: 0,
    rollupOptions: { input: resolve(root, 'view.html') },
  },
});
