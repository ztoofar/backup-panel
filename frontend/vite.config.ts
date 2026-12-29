import { defineConfig, type Plugin } from 'vite';
import react from '@vitejs/plugin-react';
import fs from 'node:fs';
import path from 'node:path';
import zlib from 'node:zlib';

/** 构建期将大体积 JS/CSS 预压缩为 .gz，显著减小 Rust 单二进制体积并加速外网加载 */
function precompressAssetsPlugin(): Plugin {
  return {
    name: 'precompress-assets',
    apply: 'build',
    closeBundle() {
      const assetsDir = path.resolve(__dirname, 'dist', 'assets');
      if (!fs.existsSync(assetsDir)) return;
      for (const name of fs.readdirSync(assetsDir)) {
        if (!name.endsWith('.js') && !name.endsWith('.css')) continue;
        const full = path.join(assetsDir, name);
        const raw = fs.readFileSync(full);
        if (raw.length < 2048) continue;
        const gz = zlib.gzipSync(raw, { level: 9 });
        if (gz.length < raw.length) {
          fs.writeFileSync(`${full}.gz`, gz);
          fs.unlinkSync(full);
        }
      }
    },
  };
}

export default defineConfig({
  plugins: [react(), precompressAssetsPlugin()],
  server: {
    port: 5173,
    proxy: {
      '/api': {
        target: 'http://127.0.0.1:8080',
        changeOrigin: true,
      },
    },
  },
  build: {
    outDir: 'dist',
    emptyOutDir: true,
    sourcemap: false,
    chunkSizeWarningLimit: 1200,
    rollupOptions: {
      output: {
        manualChunks(id) {
          if (
            id.includes('node_modules/react/') ||
            id.includes('node_modules/react-dom/') ||
            id.includes('node_modules/scheduler/')
          ) {
            return 'vendor-react';
          }
          if (
            id.includes('node_modules/antd/') ||
            id.includes('node_modules/@ant-design/') ||
            id.includes('node_modules/rc-')
          ) {
            return 'vendor-antd';
          }
        },
      },
    },
  },
});
