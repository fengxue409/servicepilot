import { defineConfig } from "vite";
import vue from "@vitejs/plugin-vue";

export default defineConfig({
  plugins: [vue()],
  clearScreen: false,
  // Tauri dev：固定端口与 tauri.conf.json 的 devUrl 一致
  server: {
    port: 5173,
    strictPort: true,
    watch: { ignored: ["**/src-tauri/**"] },
  },
  envPrefix: ["VITE_", "TAURI_ENV_*"],
  build: {
    outDir: "dist",
    target: "chrome110", // WebView2 基线
    chunkSizeWarningLimit: 1500,
    // lightningcss 会针对 chrome110 只留 -webkit-backdrop-filter，部分内核不识别；
    // esbuild 压缩器完整保留标准 + webkit 双写
    cssMinify: "esbuild",
    // Vite 8（Rolldown 内核）：rolldownOptions 替代 rollupOptions
    rolldownOptions: {},
  },
});
