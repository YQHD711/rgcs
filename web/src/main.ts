import { translate, type MessageKey, type UiLocale } from './lib/i18n/translate.ts';

/** 纯模块不在 Svelte 运行时里：优先显式 locale；省略时读 setLang 写入的 rgcs.lang（Node/测试下回退 zh-CN）。 */
function runtimeLocale(): UiLocale {
  try {
    const ls = (globalThis as { localStorage?: { getItem(k: string): string | null } }).localStorage;
    return ls?.getItem('rgcs.lang') === 'en' ? 'en' : 'zh-CN';
  } catch {
    return 'zh-CN';
  }
}
const tr = (key: MessageKey, params?: Record<string, string | number>): string =>
  translate(runtimeLocale(), key, params);
import { mount } from 'svelte';
import App from './App.svelte';
import { startFancySelect } from './studio/fancySelect';
import { applyUiZoom, loadUiZoom } from './lib/uiZoom';

const target = document.getElementById('app');
if (target === null) {
  // index.html 被改坏时不要静默白屏，至少在控制台留下线索
  throw new Error(tr('full.full-studio.main.appContainerNotFoundCheck'));
}

// 不再注册 Service Worker：
// 瓦片缓存已经搬到 gcsd 的磁盘上（crates/server/src/tiles.rs），浏览器只跟
// 127.0.0.1 打交道。原来那套 SW 方案要跟 CORS、opaque 响应、版本更新、
// 浏览器配额四条线同时周旋，而它解决的问题（跨域缓存）在后端根本不存在。

// 全局接管原生 <select>：Android WebView 弹的系统列表不受 CSS 控制，
// 深色地面站里会突然冒出一张白卡。挂载前先启动，避免首帧闪一下原生控件。
startFancySelect();

// 界面缩放：挂载**之前**应用，避免首帧按 100% 画一遍再跳大（大屏上那一下很扎眼）。
// 原生壳里走 WebView2 ZoomFactor（清晰），浏览器里退化成 CSS zoom。
void applyUiZoom(loadUiZoom());

const app = mount(App, { target });

export default app;
