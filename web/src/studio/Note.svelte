<!--
  可折叠说明条：**一行摘要 + 按需展开**。

为什么需要它：面板里那些「为什么元数据对不上 / 这一侧和另一侧有什么区别」的长解释，
默认展开时会占掉三四行、把真正的表单挤下去，每个面板都来一条就成了墙。
信息本身有用（排查时要看），所以不是删掉，而是收成一行、点开才展开。

用法：
  <Note title={'覆盖 95%，pdef 里 1776 条当前固件没有'} tone="warn">
    <span>…长解释…</span>
  </Note>
-->
<script lang="ts">
  import type { Snippet } from 'svelte';
  import { t } from '../lib/i18n/lang.svelte';

  let { title, tone = 'warn', children }: { title: string; tone?: 'warn' | 'info'; children: Snippet } = $props();

  let open = $state(false);
</script>

<div class="cn {tone}" class:open>
  <button type="button" class="cn-h" aria-expanded={open} onclick={() => (open = !open)}>
    <span class="cn-a">{open ? '▾' : '▸'}</span>
    <span class="cn-t">{title}</span>
    <span class="cn-more">{open ? t('full.full-studio.note.collapse') : t('full.full-studio.note.more')}</span>
  </button>
  {#if open}
    <div class="cn-b">{@render children()}</div>
  {/if}
</div>

<style>
  .cn {
    flex: 0 0 auto;
    font-size: 10px;
    line-height: 1.6;
    border-bottom: 1px solid #101a24;
  }
  .cn.warn {
    background: #1a1509;
    color: #c9b283;
  }
  .cn.info {
    background: #0b141c;
    color: #8ea4b5;
  }
  .cn-h {
    display: flex;
    align-items: center;
    gap: 6px;
    width: 100%;
    font: inherit;
    font-size: 10px;
    color: inherit;
    background: none;
    border: none;
    padding: 3px 8px;
    cursor: pointer;
    text-align: left;
  }
  .cn-h:hover {
    background: #1f1a0d;
  }
  .cn.info .cn-h:hover {
    background: #101c26;
  }
  .cn-a {
    width: 8px;
    color: #ffb020;
  }
  .cn.info .cn-a {
    color: #4aa3ff;
  }
  .cn-t {
    flex: 1 1 auto;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .cn-more {
    flex: 0 0 auto;
    color: #6b7c8c;
    border: 1px solid #2a3a48;
    border-radius: 3px;
    padding: 0 5px;
  }
  .cn-b {
    padding: 2px 8px 6px 22px;
    display: flex;
    flex-direction: column;
    gap: 3px;
  }
  .cn-b :global(code) {
    font-family: ui-monospace, monospace;
    color: #79c0ff;
  }
  .cn-b :global(b) {
    color: #ffb020;
  }
</style>
