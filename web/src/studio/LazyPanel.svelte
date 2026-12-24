<script lang="ts">
  /**
   * 非 core 面板的按需加载外壳。
   *
   * registry 里的 core 面板直接带同步组件；其余面板只带一个 loader（动态 import）。
   * 这里在面板**第一次真正被渲染**时才调用 loader，拿到 default 导出后挂载组件。
   * 加载期间/失败时给出可见提示，失败可重试，绝不白屏。
   */
  import type { Component } from 'svelte';
  import type { PanelLoader, PanelProps } from './registry';
  import { t } from '../lib/i18n/lang.svelte';

  let { loader, config, panelType, editing, panelId, updateConfig }: PanelProps & { loader: PanelLoader } = $props();

  /** 已解析出的面板组件。$state.raw：组件函数不需要（也不应）被深度代理 */
  let Loaded = $state.raw<Component<PanelProps> | null>(null);
  let failed = $state(false);
  let attempt = $state(0);

  $effect(() => {
    const load = loader;
    // 读取重试计数：点击「重试」后本 effect 重跑；同时清理上一次尚未完成的加载
    void attempt;
    let alive = true;
    Loaded = null;
    failed = false;
    load().then(
      (mod) => {
        if (!alive) return;
        if (mod.default) Loaded = mod.default;
        else failed = true;
      },
      () => {
        // chunk 拉取失败（断网 / 部署后旧文件名失效等）：保留外壳，给重试入口
        if (alive) failed = true;
      }
    );
    // 卸载或 loader 变化时丢弃过期结果，避免竞态把旧面板挂到新位置
    return () => {
      alive = false;
    };
  });
</script>

{#if Loaded}
  <Loaded {config} {panelType} {editing} {panelId} {updateConfig} />
{:else if failed}
  <div class="fail" role="alert">
    <span>{t('full.full-studio.lazy.loadFailed')}</span>
    <button class="retry" onclick={() => (attempt += 1)}>{t('full.full-studio.lazy.retry')}</button>
  </div>
{:else}
  <div class="loading" role="status">{t('full.full-studio.lazy.loading')}</div>
{/if}

<style>
  .loading,
  .fail {
    padding: 12px;
    font-size: 12px;
    color: #8ea4b5;
  }
  .fail {
    display: flex;
    align-items: center;
    gap: 8px;
    flex-wrap: wrap;
    color: #ff6b6b;
  }
  .retry {
    font: inherit;
    font-size: 12px;
    color: #8ea4b5;
    background: #0a1219;
    border: 1px solid #1b2a36;
    border-radius: 3px;
    padding: 2px 8px;
    cursor: pointer;
  }
  .retry:hover {
    color: #35d07f;
    border-color: #35d07f;
  }
</style>
