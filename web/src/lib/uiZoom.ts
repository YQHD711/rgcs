/**
 * 界面缩放：解决「在 2560 宽的大屏上字像针尖」这个实际问题。
 *
 * 两条通路，按可用性自动选：
 *
 *   1. **Tauri 壳**（桌面 exe / 移动端原生）：invoke('set_ui_zoom') → WebView2 的
 *      ZoomFactor。这是**布局缩放**：它会同时抬高 devicePixelRatio，于是
 *      hud / map / plot 这些 canvas 按新 DPR 重新分配 backing store —— 放大但不糊。
 *   2. **纯浏览器**（直接开 http://127.0.0.1:<port> 的标签页）：退化成
 *      document.documentElement.style.zoom。位图会被合成缩放，HUD 会略糊，
 *      但总比 11px 强；浏览器里没有别的选择。
 *
 * 偏好存 localStorage 而不是后端 settings：它是**这台机器这块屏**的属性，
 * 跟飞控、跟 data/ 目录没有关系，不该被同步到别的设备上。
 */

const KEY = 'rgcs.uiZoom';

/** 可选档位。0 = 跟随屏幕（自动），其余是倍数。 */
export const UI_ZOOM_CHOICES: { value: number; label?: string }[] = [
  { value: 0 },
  { value: 1, label: '100%' },
  { value: 1.15, label: '115%' },
  { value: 1.25, label: '125%' },
  { value: 1.5, label: '150%' },
  { value: 1.75, label: '175%' },
  { value: 2, label: '200%' }
];

interface TauriGlobal {
  core?: { invoke?: (cmd: string, args?: Record<string, unknown>) => Promise<unknown> };
}

function tauri(): TauriGlobal | null {
  const t = (globalThis as { __TAURI__?: TauriGlobal }).__TAURI__;
  return t ?? null;
}

/**
 * 按屏幕 CSS 宽度算默认倍数：**1920 宽 = 100%，越宽按比例放大，封顶 125%**。
 *
 * 与 desktop/src/lib.rs 的 default_ui_zoom 严格同一公式：
 * 原生侧先设一次（页面还没起来时就能生效），这里在 localStorage 有用户选择时覆盖它。
 * 两边都写一份是**故意的** —— 不能让「没有 JS 的那 200 毫秒」出现闪一下的小字。
 *
 * 为什么封顶 125% 而不是一路放大到 150%：2560 屏上 1.5 倍会把逻辑宽度压到 1706，
 * 仪表盘本来就并排的栏被挤掉，信息密度反而下降。字号要跟着屏走，不是越大越好。
 */
export function autoUiZoom(): number {
  const cssWidth = typeof window !== 'undefined' && window.screen ? window.screen.width : 1920;
  return Math.min(1.25, Math.max(1, cssWidth / 1920));
}

/** 读用户偏好；没存过就是 0（自动）。 */
export function loadUiZoom(): number {
  try {
    const raw = localStorage.getItem(KEY);
    if (raw === null) return 0;
    const n = Number(raw);
    return Number.isFinite(n) && n >= 0 && n <= 3 ? n : 0;
  } catch {
    return 0;
  }
}

export function saveUiZoom(pref: number): void {
  try {
    localStorage.setItem(KEY, String(pref));
  } catch {
    // 隐私模式 / 配额满：本次生效即可，不必让设置面板报错
  }
}

/**
 * 应用缩放。pref = 0 表示自动。
 * 返回**实际生效**的倍数（自动档由屏幕决定），设置面板拿它回显。
 */
export async function applyUiZoom(pref: number): Promise<number> {
  const t = tauri();
  if (t?.core?.invoke) {
    try {
      const got = await t.core.invoke('set_ui_zoom', { zoom: pref > 0 ? pref : 0 });
      const z = typeof got === 'number' ? got : pref > 0 ? pref : autoUiZoom();
      // 原生侧已经把 canvas 的 DPR 一起抬了，别再把 CSS zoom 叠上去
      document.documentElement.style.zoom = '';
      return z;
    } catch {
      // 命令不可用（旧壳、权限没放行）→ 落到下面的 CSS 兜底
    }
  }
  const z = pref > 0 ? pref : autoUiZoom();
  document.documentElement.style.zoom = String(z);
  return z;
}
