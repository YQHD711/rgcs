import { defineConfig } from 'vite';
import { svelte } from '@sveltejs/vite-plugin-svelte';

// 为什么 dev/preview 都配 proxy：验收要在 iPad 上用局域网 IP 打开 dev server，
// 而生产环境下 /ws 由反向代理（nginx/caddy）转给 127.0.0.1:8080。
// ws: true 是必须的——Vite 默认只代理 HTTP，不代理 Upgrade 请求。
const proxy = {
  '^/settings(?:[?]|$)': 'http://127.0.0.1:8080',
  '^/(rtk|files|logs|ai|firmware|mission)/': 'http://127.0.0.1:8080',
  '/tile/': 'http://127.0.0.1:8080',
  '/tiles/': 'http://127.0.0.1:8080',
  '/ws': {
    target: 'ws://127.0.0.1:8080',
    ws: true,
    changeOrigin: true
  },
  // 视频独立 WebSocket（Rust 媒体网关推二进制帧）；dev/preview 代理必须单独配。
  '/video/ws': {
    target: 'ws://127.0.0.1:8080',
    ws: true,
    changeOrigin: true
  }
};

export default defineConfig({
  plugins: [svelte()],
  server: {
    port: 5173,
    strictPort: true,
    // 监听 0.0.0.0：iPad 必须用局域网 IP 直连，127.0.0.1 是够不着的（PITFALLS F4）
    host: true,
    proxy
  },
  preview: {
    port: 5173,
    strictPort: true,
    host: true,
    proxy
  },
  build: {
    target: 'es2022',
    // 生产构建默认不产出 sourcemap：
    //   * .map 是 JS 的两倍多（原 6.7 MB），只有打开 DevTools 才会请求，白白占 dist 体积；
    //   * Tauri / APK 把 web/dist 整块打包（Android 经 include_dir 编进 .so），
    //     旧行为靠 RGCS_NO_SOURCEMAP=1 单独关，漏传一次就原样进包。
    // 需要线上/发布包排查时显式 `RGCS_SOURCEMAP=1 pnpm build` 重新打开。
    // 不用 process.env 直接读：本仓的 tsconfig 不带 Node 类型，svelte-check 会报
    // "Cannot find name 'process'"。从 globalThis 上取一次就够了。
    sourcemap:
      (globalThis as { process?: { env?: Record<string, string | undefined> } }).process?.env?.RGCS_SOURCEMAP === '1',
    rollupOptions: {
      output: {
        manualChunks(id) {
          // 参数中文词典（zh.generated.ts）约 1.6 MB，是主入口包里最大的一块。
          // 单独拆 chunk：主入口缩小、两包由 Vite 注入的 modulepreload 并行下载，
          // 词典自身也获得独立缓存（只改翻译时主入口 hash 不变）。
          if (id.replace(/\\/g, '/').includes('/lib/i18n/zh.generated.ts')) return 'zh-dict';
          return undefined;
        }
      }
    }
  }
});
