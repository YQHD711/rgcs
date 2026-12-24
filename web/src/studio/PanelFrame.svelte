<script lang="ts">
  /**
   * 面板外壳：标题栏 + 主体。
   *
   * 严格分工：外壳只处理"布局相关"的东西（标题、fps 读数、编辑按钮），
   * **不碰任何遥测数据**。面板本体自己决定要不要读 Float32Array、要不要走 rAF。
   */
  import { onMount } from 'svelte';
  import type { PanelNode } from './types';
  import { aliasOf, getPanel, PANEL_GROUPS, PANELS, panelGroupLabel, type PanelSpec } from './registry';
  import { t } from '../lib/i18n/lang.svelte';
  import { readPanelFps } from './fpsBus';
  import HudConfigMenu from './panels/HudConfigMenu.svelte';
  import LazyPanel from './LazyPanel.svelte';

  export interface PanelActions {
    split(id: string, direction: 'row' | 'column'): void;
    close(id: string): void;
    changeType(id: string, type: string): void;
    changeConfig(id: string, patch: Record<string, unknown>): void;
    /** 把这一块放大到占满工作区 / 还原（同一块再按一次就还原） */
    expand(id: string): void;
    /** 布局被就地改过（目前只有拖分隔条）：通知外壳落盘 */
    changed(): void;
  }

  let {
    node,
    editing,
    actions,
    expanded = false,
    bare = false
  }: {
    node: PanelNode;
    editing: boolean;
    actions: PanelActions;
    /** 这块面板当前是不是被放大成整屏 */
    expanded?: boolean;
    /**
     * 不画标题栏。
     *
     * 单格视图下面板标题（"地图"）和页签上那个高亮的"地图"是同一句话，
     * 两条各占 28 px；在 317 px 高的真机上，这就是地图本体的 1/6。
     * 单格时标题交给页签，这里只剩内容。
     */
    bare?: boolean;
  } = $props();

  /** HUD 配置浮层是否展开（只在编辑模式出现） */
  let hudMenuOpen = $state(false);

  const spec = $derived(getPanel(node.type));
  /** 这个类型是不是已废弃、被别名接住的（旧存档会走到这里） */
  const aliasedTo = $derived(aliasOf(node.type));

  /**
   * 合并 defaultConfig 与 node.config，**并处理 `def-*` 面板的冲突**。
   *
   * 背景：`def-rtl` 这类面板靠 defaultConfig 指定子定义（`{def:'rtl'}`）。
   * 但 PanelEditor 内部还有一个能写 `config.def` 的下拉，用户点了之后
   * `node.config.def` 会变成别的值，而 `node.type` 仍是 `def-rtl`——
   * 于是面板头部显示"返航行为"、内部却渲染"消息流速率"。
   *
   * 修法：**type 是 `def-xxx` 时，def 一律由 type 推导**，`node.config` 里的同名键被忽略。
   * 这样即使旧布局里存了脏值，显示也永远与类型一致。
   */
  function mergedConfig(s: PanelSpec, n: PanelNode): Record<string, unknown> {
    const merged = { ...s.defaultConfig, ...n.config };
    if (n.type.startsWith('def-')) {
      merged.def = n.type.slice(4);
    }
    return merged;
  }
  const title = $derived(spec?.title ?? node.type);

  /**
   * 这一格是不是"矮"（一屏网格里常见：180 px 高，减掉标题栏只剩 150）。
   *
   * 矮的时候某些面板的顶部工具条会把整格吃掉 —— 最典型的是地图：
   * 图源下拉 + 瓦片计数 + 跟随/回中 + 一行提示，加起来比格子本身还高，
   * 结果"地图面板"里一块地图都看不见。矮格子里先把本体让出来，
   * 工具条等放大（⤢）之后再出现。
   */
  let frameEl: HTMLElement | undefined = $state();
  let short = $state(false);
  /*
    320：真机单格视图下面板是 246 px（317 视口 - 33 顶栏 - 26 页签 - 留白），
    分格时是 110–180。门槛必须比"最高的单格"还高，否则最常见的形态
    （单格看地图）反而不压缩 —— 那是这条规则第一次上线时的 bug。
  */
  const SHORT_H = 320;
  $effect(() => {
    const el = frameEl;
    if (el === undefined) return;
    const measure = () => {
      short = el.clientHeight > 0 && el.clientHeight < SHORT_H;
    };
    measure();
    const ro = new ResizeObserver(measure);
    ro.observe(el);
    return () => ro.disconnect();
  });

  // 5 Hz 读一次 fps：这是低频读数字，不是把高频数据塞进响应式
  let fps = $state<number | null>(null);
  onMount(() => {
    const timer = window.setInterval(() => {
      fps = spec?.highFrequency === true ? Math.round(readPanelFps(node.id) ?? 0) : null;
    }, 200);
    return () => window.clearInterval(timer);
  });

  const providerChoices = [
    {
      id: 'amap-road',
      get label() {
        return t('full.full-studio.pf.amapRoad');
      }
    },
    {
      id: 'amap-sat',
      get label() {
        return t('full.full-studio.pf.amapSat');
      }
    },
    { id: 'osm-de', label: 'OSM (WGS84)' },
    { id: 'osm-fr-hot', label: 'OSM HOT (WGS84)' },
    {
      id: 'esri-world-imagery',
      get label() {
        return t('full.full-studio.pf.esri');
      }
    }
  ];
</script>

<section class="frame" class:short bind:this={frameEl}>
  {#if !bare}
    <header class="head">
      <span class="title">{title}</span>
      {#if spec?.placeholder}
        <span class="tag">{t('full.full-studio.pf.notImplemented')}</span>
      {/if}
      {#if aliasedTo !== undefined}
        <!--
        旧布局里存的是已废弃的类型名。**不能只静默接住**——
        用户会疑惑「我的调参面板怎么变成 PID 调参了」，
        而且下次保存布局时类型会被顺手改掉，得有解释。
      -->
        <span class="tag merged" title={t('full.full-studio.pf.mergedTitle', { name: spec?.title ?? aliasedTo ?? '' })}>
          {t('full.full-studio.pf.merged')}
        </span>
      {/if}
      {#if spec?.highFrequency}
        <span class="fps">{fps === null ? '—' : fps} fps</span>
      {/if}

      <span class="grow"></span>

      <!--
      放大 / 还原：一屏概览下每块只有几行高，看细节必须先把它撑满。
      常驻（不藏在编辑模式里）—— 这是移动端最常用的操作，不是"配置"。
    -->
      <button
        class="ic exp"
        title={expanded ? t('full.full-studio.pf.restoreTitle') : t('full.full-studio.pf.expandTitle')}
        aria-label={expanded ? t('full.full-studio.pf.restoreAria') : t('full.full-studio.pf.expandAria')}
        onclick={() => actions.expand(node.id)}
      >
        {expanded ? '⤡' : '⤢'}
      </button>

      {#if node.type === 'map'}
        <!-- 与地图面板自己的图源下拉重复；窄屏下这句会挤掉标题，直接藏起来 -->
        <select
          class="mini prov"
          title={t('full.full-studio.pf.sourceCoord')}
          value={typeof node.config.provider === 'string' ? node.config.provider : 'amap-road'}
          onchange={(e) => actions.changeConfig(node.id, { provider: (e.currentTarget as HTMLSelectElement).value })}
        >
          {#each providerChoices as c (c.id)}
            <option value={c.id}>{c.label}</option>
          {/each}
        </select>
      {/if}

      {#if editing}
        {#if node.type === 'hud'}
          <!-- HUD 的显示开关：齿轮在编辑模式才出现，飞行时不该有东西能弹出来 -->
          <button class="ic" title={t('full.full-studio.pf.hudDisplay')} onclick={() => (hudMenuOpen = !hudMenuOpen)}>
            ⚙
          </button>
        {/if}
        <select
          class="mini"
          title={t('full.full-studio.pf.changePanelType')}
          value={node.type}
          onchange={(e) => actions.changeType(node.id, (e.currentTarget as HTMLSelectElement).value)}
        >
          <!-- 按功能区分组：24 个面板平铺在一个下拉里没人找得到 -->
          {#each PANEL_GROUPS as g (g)}
            {@const items = PANELS.filter((p) => p.group === g)}
            {#if items.length > 0}
              <optgroup label={panelGroupLabel(g)}>
                {#each items as p (p.type)}
                  <option value={p.type}>{p.title}</option>
                {/each}
              </optgroup>
            {/if}
          {/each}
        </select>
        <button
          class="ic"
          title={t('full.full-studio.pf.splitHorizontal')}
          onclick={() => actions.split(node.id, 'row')}
        >
          ◫
        </button>
        <button
          class="ic"
          title={t('full.full-studio.pf.splitVertical')}
          onclick={() => actions.split(node.id, 'column')}
        >
          ⊟
        </button>
        <button class="ic danger" title={t('full.full-studio.pf.closePanel')} onclick={() => actions.close(node.id)}>
          ×
        </button>
      {/if}

      {#if editing && node.type === 'hud' && hudMenuOpen}
        <HudConfigMenu
          config={node.config}
          update={(patch) => actions.changeConfig(node.id, patch)}
          close={() => (hudMenuOpen = false)}
        />
      {/if}
    </header>
  {/if}

  <div class="body">
    {#if spec === undefined}
      <div class="unknown">{t('full.full-studio.pf.unavailableOld')}</div>
    {:else if spec.loader !== undefined}
      <!-- 非 core 面板：组件在独立 chunk 里，首次渲染时才按需拉取（见 registry 的分档 loader 与 LazyPanel） -->
      <LazyPanel
        loader={spec.loader}
        config={mergedConfig(spec, node)}
        {editing}
        panelId={node.id}
        panelType={node.type}
        updateConfig={(patch) => actions.changeConfig(node.id, patch)}
      />
    {:else if spec.component !== undefined}
      {@const Comp = spec.component}
      <!--
        **必须合并 defaultConfig**：布局里存的是 node.config，新建面板时通常是空的。
        不合并的话，"def-failsafe" 这类靠 defaultConfig 指定子定义的注册项
        会把 undefined 传给面板，面板只能退回第一个定义（实测：失效保护显示成了空速计）。
      -->
      <Comp
        config={mergedConfig(spec, node)}
        {editing}
        panelId={node.id}
        panelType={node.type}
        updateConfig={(patch) => actions.changeConfig(node.id, patch)}
      />
    {:else}
      <!-- 理论上到不了（loader 表漏项由 test-edition 逐档拦截）；给兜底提示，不留白屏 -->
      <div class="unknown">{t('full.full-studio.pf.unavailableBuild')}</div>
    {/if}
  </div>
</section>

<style>
  .frame {
    display: flex;
    flex-direction: column;
    height: 100%;
    min-width: 0;
    min-height: 0;
    background: #0d151e;
    border: 1px solid #263848;
    border-radius: 10px;
    overflow: hidden;
    /* 一格顶边一道极淡的高光：一屏网格里 4–6 个同色方块，靠边框分不清层次 */
    box-shadow:
      inset 0 1px 0 #ffffff0b,
      0 6px 16px #0002;
    transition:
      border-color 140ms ease,
      box-shadow 140ms ease;
  }
  .frame:hover {
    border-color: #3a5367;
    box-shadow:
      inset 0 1px 0 #ffffff0b,
      0 8px 20px #0003;
  }
  /* 标题栏统一按手机给尺寸：34px 高、13px 字、左右各 10px。
     原来的 22px/11px 是按桌面鼠标密度定的，手指点不到、也读不清。 */
  .head {
    position: relative;
    display: flex;
    align-items: center;
    gap: 6px;
    padding: 4px 10px;
    background: linear-gradient(#172431, #111b25);
    border-bottom: 1px solid #263744;
    font-size: 12px;
    color: #9eafbd;
    flex: 0 0 auto;
    min-height: 34px;
  }
  .title {
    font-weight: 600;
    color: #e0eaf2;
    letter-spacing: 0.01em;
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
  }
  .tag.merged {
    background: #2a2113;
    color: #d9a441;
    border-color: #4a3a1d;
  }
  .tag {
    color: #ffb020;
    border: 1px solid #4a3a12;
    border-radius: 3px;
    padding: 1px 5px;
    font-size: 10px;
  }
  .fps {
    color: #35d07f;
    font-variant-numeric: tabular-nums;
  }
  .grow {
    flex: 1 1 auto;
  }
  .mini {
    font: inherit;
    font-size: 10px;
    color: #a8b8c5;
    background: #101b25;
    border: 1px solid #2a3b49;
    border-radius: 5px;
    padding: 2px 5px;
    max-width: 120px;
  }
  .ic {
    font: inherit;
    font-size: 12px;
    line-height: 1;
    color: #a8b8c5;
    background: #101b25;
    border: 1px solid #2a3b49;
    border-radius: 6px;
    padding: 4px 7px;
    min-width: 30px;
    min-height: 30px;
    cursor: pointer;
  }
  .ic:hover {
    color: #35d07f;
    border-color: #35d07f;
  }
  .ic.danger:hover {
    color: #ff6b6b;
    border-color: #ff6b6b;
  }
  /*
    面板内容自己可滚：一屏概览下每块只有几十到两百 px，内容必然放不下 ——
    以前这里是 overflow:hidden，超出的行直接被切掉（状态总览第三行"手令率"就是这么没的）。
    改成 auto 后，"看得全"仍靠 ⤢ 放大，但至少矮卡片里也能上下划两下看剩余行。
    overscroll-behavior: contain 防止划到底以后把滚动传给整页（一屏模式不该整页动）。
  */
  .body {
    flex: 1 1 auto;
    min-height: 0;
    position: relative;
    overflow: auto;
    overscroll-behavior: contain;
    scrollbar-color: #344a5d transparent;
  }
  .unknown {
    padding: 12px;
    color: #ff6b6b;
    font-size: 12px;
  }
  /* 放大按钮：手机上要能一指点中，所以给足 34×26 的触点。
     它只有一个字符，视觉上仍然很小 —— 放大的是可点区域，不是图标。 */
  .ic.exp {
    min-width: 34px;
    min-height: 26px;
    padding: 0 4px;
    font-size: 13px;
    line-height: 1;
    background: #101d28;
    border-color: #1f3140;
    border-radius: 5px;
  }
  .ic.exp:hover {
    background: #16283a;
  }

  /*
    矮格子（分格视图里很常见：整格 234 px，减掉标题栏只剩 206）。
    地图面板的工具栏本身是 flex-wrap 的，两行就吃掉 96 px，再加一行提示，
    地图本体只剩几十 px —— 看着像"地图面板里没有地图"。
    这里**不整条隐藏**（那样跟随/回中/图源都没了），而是压成一行、允许横滑，
    提示行收掉。类名来自 MapPanel 的结构（跨组件，只能用 :global）。
  */
  /*
    工具栏改成**浮在地图上**（绝对定位），不再占布局高度：
    36 px 在 234 px 的面板上是六分之一，而工具栏本来就是"偶尔点一下"的东西。
    浮层贴面板顶边，下面那块地图可以照常拖动 —— 想完全让开就点 ⤢ 之外的
    空白处拖地图。半透明底保证压在地形图上也能读。
  */
  .frame.short :global(.mp) {
    position: relative;
  }
  .frame.short :global(.mp > .bar) {
    position: absolute;
    top: 4px;
    left: 4px;
    right: 4px;
    z-index: 3;
    flex-wrap: nowrap;
    overflow-x: auto;
    overflow-y: hidden;
    gap: 4px;
    padding: 2px 6px;
    border-radius: 6px;
    background: #0a1119e0;
    backdrop-filter: blur(3px);
    scrollbar-width: none;
  }
  .frame.short :global(.mp.edit > .bar),
  .frame.short :global(.mp:has(.layerbar, .plan-tip) > .bar) {
    position: relative;
    inset: auto;
  }
  .frame.short :global(.mp > .bar)::-webkit-scrollbar {
    display: none;
  }
  .frame.short :global(.mp > .bar .src),
  .frame.short :global(.mp > .bar .fsel-btn) {
    flex: 0 0 auto;
    max-width: 160px;
  }
  .frame.short :global(.mp > .note),
  .frame.short :global(.mp > .hover) {
    display: none;
  }

  /* ---- 窄屏（手机）----
     原来压到 18 px / 10 px 是"省高度"的老账：现在一屏概览下每块面板只有
     几十到两百 px，标题栏省出来的 8 px 换不来可读性，反而让 ⤢ 按钮点不中。
     所以窄屏只把 fps / 图源下拉藏掉，标题栏保持 26 px。 */
  @media (max-width: 1100px), (max-height: 700px) {
    .head {
      min-height: 26px;
      padding: 2px 6px;
      font-size: 11.5px;
      gap: 5px;
    }
    .fps {
      display: none;
    }
    .prov {
      display: none;
    }
    .mini {
      max-width: 84px;
    }
    .ic {
      font-size: 12px;
      padding: 2px 5px;
    }
  }
</style>
