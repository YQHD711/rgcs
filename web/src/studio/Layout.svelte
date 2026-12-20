<script lang="ts">
  /**
   * 布局树渲染器（递归）。
   *
   * 只有两种节点：split 渲染成 flex 容器 + 分隔条，panel 渲染成面板外壳。
   * 分隔条拖动直接改 node.sizes（$state 深代理，改字段就会重排），不碰任何高频数据通路。
   *
   * 自引用：Svelte 5 移除了 <svelte:self>，改成普通地 import 自己。
   *
   * 两种观看方式（`fit`）：
   *   - **一屏概览（fit=true，默认）**：面板铺满视口，**不滚动**。排列由预设决定
   *     （`toFitGrid`：2–3 列 × 1–2 行的网格），每块的下限靠 CSS 的
   *     min-height / min-width 兜。看细节点标题栏右端的 ⤢ 放大。
   *   - **滚动阅读（fit=false）**：老行为，每块给最小高度，可以滚。
   *     面板内容一屏放不下时（长参数表、日志）用它更舒服。
   *
   * 手机是**横屏**用的（Android 壳锁 sensorLandscape，可用区约 890×400）：
   * 宽度富余、高度紧张，所以网格是横着铺的，不是竖着堆的。
   */
  import { getPlanning } from './planning';
  const planning = getPlanning();
  import Self from './Layout.svelte';
  import PanelFrame from './PanelFrame.svelte';
  import type { PanelActions } from './PanelFrame.svelte';
  import { subtreeHasPanel } from './layout';
  import type { LayoutNode } from './types';

  let {
    node,
    editing,
    actions,
    fit = false,
    expandedId = null
  }: {
    node: LayoutNode;
    editing: boolean;
    actions: PanelActions;
    fit?: boolean;
    /** 被放大到占满工作区的面板 id（null = 正常分格） */
    expandedId?: string | null;
  } = $props();

  let containerEl: HTMLDivElement | undefined = $state();

  /** 方向完全照布局树走（一屏网格的 row/column 都是排好的，不再二次折叠） */
  const vertical = $derived(node.kind !== 'split' || node.direction !== 'row');

  /**
   * 放大模式下"活下来的那一格"。
   *
   * 光把其余格 display:none 是不够的：**flex-grow 之和小于 1 时，浏览器只分配
   * (sum × 自由空间)**（CSS Flexbox §9.7 的保底规则）。预设的份额是按 1 归一的，
   * 少了三格之后 sum 只剩 0.3125，于是地图放大后仍然只有 229 px 高 ——
   * 看上去像"放大没生效"。所以活下来的格单独标出来，用 flex:1 吃满。
   */
  function hasMap(child: LayoutNode): boolean {
    return planning.mapId !== null && subtreeHasPanel(child, planning.mapId);
  }

  const paired = $derived(
    node.kind === 'split' &&
      node.children.some((c) => hasMap(c) && !isSolo(c)) &&
      node.children.some((c) => isSolo(c) && !hasMap(c))
  );

  function isSolo(child: LayoutNode): boolean {
    return expandedId !== null && node.kind === 'split' && subtreeHasPanel(child, expandedId);
  }

  /**
   * 按面板类型给最小高度（**只在滚动阅读模式下生效**）。
   *
   * 统一 300 px 对「一行行读」的面板（参数表、日志）够用，但 HUD / 地图 / 曲线
   * 是**按形状看**的：300 px 高、390 px 宽会把它们压成一条扁缝 ——
   * HUD 的姿态球半径只剩 60 出头，地图还没铺开就撞到边。所以这几类单独给高。
   */
  function cellMinH(n: LayoutNode): string | undefined {
    if (n.kind !== 'panel') return undefined;
    switch (n.type) {
      case 'hud':
        // 接近正方形：姿态球 + 底部状态行都要位置
        return '460px';
      case 'map':
      case 'scene':
        return '400px';
      case 'plot':
      case 'spectrum':
        return '340px';
      default:
        return undefined;
    }
  }

  /**
   * 拖动分隔条：delta 换算成"占容器的比例"，只重分配相邻两格，总和保持不变。
   * 用 pointerdown 时的快照算，避免"边拖边读当前值"带来的累积误差。
   */
  function startDrag(ev: PointerEvent, index: number): void {
    if (node.kind !== 'split') return;
    const el = containerEl;
    if (el === undefined) return;
    ev.preventDefault();

    const split = node;
    const rect = el.getBoundingClientRect();
    const horizontal = !vertical;
    const total = horizontal ? rect.width : rect.height;
    if (total <= 0) return;

    const startPos = horizontal ? ev.clientX : ev.clientY;
    const a0 = split.sizes[index] ?? 0.5;
    const b0 = split.sizes[index + 1] ?? 0.5;
    const sum = a0 + b0;
    const MIN = 0.12;

    const move = (e: PointerEvent) => {
      const pos = horizontal ? e.clientX : e.clientY;
      const delta = (pos - startPos) / total;
      const nextA = Math.max(MIN, Math.min(sum - MIN, a0 + delta));
      split.sizes[index] = nextA;
      split.sizes[index + 1] = sum - nextA;
    };
    const up = () => {
      window.removeEventListener('pointermove', move);
      window.removeEventListener('pointerup', up);
      window.removeEventListener('pointercancel', up);
      // 拖完才落盘一次：拖动过程中每帧写 localStorage 是没必要的 I/O
      actions.changed();
    };
    window.addEventListener('pointermove', move);
    window.addEventListener('pointerup', up);
    window.addEventListener('pointercancel', up);
  }
</script>

{#if node.kind === 'split'}
  <div
    class="split"
    class:vertical
    class:paired
    class:fit
    bind:this={containerEl}
    style:flex-direction={vertical ? 'column' : 'row'}
  >
    {#each node.children as child, i (child.id)}
      <!--
        放大模式：只留被放大的那一块。用 display:none 而不是"只渲染一块"，
        是为了让其余面板的 canvas / rAF 不重挂载 —— 地图放大再缩回去，
        瓦片缓存还在，不会白一遍。
      -->
      <div
        class="cell"
        class:solo={!paired && (isSolo(child) || hasMap(child))}
        class:properties={paired && isSolo(child)}
        style:flex="{node.sizes[i] ?? 1 / node.children.length} 1 0"
        style:min-height={fit ? undefined : cellMinH(child)}
        style:display={expandedId !== null && !isSolo(child) && !hasMap(child) ? 'none' : undefined}
      >
        <Self node={child} {editing} {actions} {fit} {expandedId} />
      </div>
      {#if i < node.children.length - 1}
        <div
          class="divider"
          class:vertical
          class:editing
          class:fit
          class:hidden={expandedId !== null}
          role="separator"
          onpointerdown={(e) => startDrag(e, i)}
        ></div>
      {/if}
    {/each}
  </div>
{:else}
  <!-- 单格视图里这块面板的标题由页签代劳，外壳不再画标题栏（省 28 px，见 PanelFrame 的 bare） -->
  <PanelFrame
    {node}
    {editing}
    {actions}
    expanded={expandedId === node.id}
    bare={expandedId === node.id || hasMap(node)}
  />
{/if}

<style>
  .split.fit.paired {
    flex-direction: row !important;
  }
  .split.fit.paired > .cell {
    flex: 1 1 0 !important;
    min-width: 0;
    min-height: 0;
  }
  .split.fit.paired > .cell.properties {
    order: 1;
    flex: 0 0 clamp(300px, 32%, 430px) !important;
    border-left: 1px solid #304253;
  }
  @media (max-width: 650px) {
    .split.fit.paired {
      flex-direction: column !important;
    }
    .split.fit.paired > .cell.properties {
      flex-basis: 42% !important;
    }
  }
  .split {
    display: flex;
    width: 100%;
    height: 100%;
    min-width: 0;
    min-height: 0;
  }
  /*
    滚动阅读模式：允许纵向滚动，并给每块面板一个最小高度。
    没有这两条时，5 块面板在手机上各分 20% 高 —— 标题栏 + 两行就没了，
    也就是"挤"的真正来源。最小高度 300px 的依据：标题栏 34px + 6 行 13px 文本。
  */
  .split.vertical {
    overflow-y: auto;
    overflow-x: hidden;
    overscroll-behavior: contain;
  }
  .split.vertical > .cell {
    min-height: 300px;
  }
  /*
    一屏概览：不滚动，尺寸按份额分。下限的依据 ——
    高 96 px = 标题栏 26 + 两行正文 + 留白；宽 180 px = 标题至少放得下四个汉字。
    再小就只剩标题，那块面板等于不存在。
  */
  .split.fit {
    overflow: hidden;
  }
  .split.fit > .cell {
    min-height: 96px;
  }
  .split.fit:not(.vertical) > .cell {
    min-width: 180px;
  }
  .cell {
    min-width: 0;
    min-height: 0;
    overflow: hidden;
    display: flex;
  }
  /* 放大模式：活下来的那一格吃满整块（理由见 script 里的 soloIds） */
  .split > .cell.solo {
    flex: 1 1 0 !important;
  }
  .cell > :global(*) {
    flex: 1 1 auto;
    min-width: 0;
    min-height: 0;
  }
  /* 分隔条加宽到 10px：手机上 5px 抓不住，而它没有任何视觉信息，只是拖拽目标 */
  .divider {
    flex: 0 0 auto;
    width: 10px;
    cursor: col-resize;
    background: #0d1720;
    border-left: 1px solid #16232e;
    border-right: 1px solid #16232e;
    touch-action: none;
  }
  .divider.vertical {
    width: auto;
    height: 10px;
    cursor: row-resize;
    border-left: none;
    border-right: none;
    border-top: 1px solid #16232e;
    border-bottom: 1px solid #16232e;
  }
  /*
    一屏概览里分隔条压到 4 px，并且**不再画边框**：它是卡片之间的空隙，
    不是一条"线"。10 px 的三条分隔条在 356 px 高的屏上要吃掉 30 px，
    正好是一整行数据。4 px 仍抓得住（手指触点本来就有几 px 容差）。
  */
  .split.fit > .divider {
    width: 4px;
    height: 4px;
    background: #06090d;
    border: none;
  }
  .split.fit > .divider:hover,
  .split.fit > .divider.editing {
    background: #1b3346;
  }
  /* 放大模式下只剩一格，分隔条既没有第二个目标也没法拖，直接不占位置 */
  .divider.hidden {
    display: none;
  }
  .divider:hover,
  .divider.editing {
    background: #1b3346;
  }
</style>
