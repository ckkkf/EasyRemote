import { defineConfig } from "vite";
import react from "@vitejs/plugin-react";

// The dev server proxies the control-plane API (REST + WebSocket) to the
// locally running er-server. Production builds are served from the same origin
// as the API, so the client always talks to a relative "/api/v1" base.
export default defineConfig({
  plugins: [react()],
  server: {
    host: "127.0.0.1",
    port: 5173,
    strictPort: true,
    proxy: {
      "/api": {
        target: "http://127.0.0.1:8787",
        changeOrigin: false,
        ws: true,
      },
    },
  },
  build: {
    outDir: "dist",
    target: "es2022",
    cssCodeSplit: false,
    sourcemap: false,
  },
});
