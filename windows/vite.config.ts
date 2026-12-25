import { defineConfig } from "vite";
import { resolve } from "node:path";

export default defineConfig({
  clearScreen: false,
  server: {
    port: 1420,
    strictPort: true,
    host: "127.0.0.1",
    // Allow serving Aura Music Player assets from the sibling musicplayer/ repo.
    fs: { allow: [resolve(__dirname), resolve(__dirname, "../../musicplayer/musicplayer/src")] },
    // Cargo writes and locks files under target/ while Vite starts; watching them
    // crashes Vite on Windows with EBUSY. Tauri watches src-tauri/ itself.
    watch: { ignored: ["**/target/**", "**/src-tauri/**"] },
  },
  resolve: {
    // Ensure @tauri-apps/* imports inside ../../musicplayer/musicplayer/src resolve
    // cleanly from pepper/windows/node_modules even if musicplayer/node_modules is absent.
    alias: {
      "@tauri-apps/api": resolve(__dirname, "node_modules/@tauri-apps/api"),
      "@tauri-apps/plugin-dialog": resolve(__dirname, "node_modules/@tauri-apps/plugin-dialog"),
    },
    dedupe: ["@tauri-apps/api", "@tauri-apps/plugin-dialog"],
  },
  envPrefix: ["VITE_", "TAURI_ENV_"],
  build: {
    target: "chrome110",
    minify: "esbuild",
    sourcemap: false,
    emptyOutDir: true,
    rollupOptions: {
      input: {
        island: resolve(__dirname, "index.html"),
        settings: resolve(__dirname, "settings.html"),
        mochi: resolve(__dirname, "mochi.html"),
        music: resolve(__dirname, "music.html"),
      },
      output: {
        // The interface's strings in every language (src/i18n/*.json) make a
        // chunk of their own, kept apart from the code that changes more often.
        manualChunks: (id) => (/[\\/]src[\\/]i18n[\\/][^\\/]+\.json$/.test(id) ? "i18n" : undefined),
      },
    },
    // That chunk is about 0.8 MB and loaded from disk, never downloaded: the
    // default 500 kB warning is meant for web pages.
    chunkSizeWarningLimit: 1200,
  },
});
