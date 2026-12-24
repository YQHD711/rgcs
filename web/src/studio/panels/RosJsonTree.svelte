<script lang="ts">
  import RosJsonTree from './RosJsonTree.svelte';
  import { t } from '../../lib/i18n/lang.svelte';
  /** 递归 JSON 树（Raw Messages 查看器）：对象/数组可折叠，基础类型着色。 */
  let { value, name = '', depth = 0 }: { value: unknown; name?: string; depth?: number } = $props();

  let isContainer = $derived(value !== null && typeof value === 'object');
  let entries = $derived(
    value !== null && typeof value === 'object'
      ? Array.isArray(value)
        ? value.map((v, i) => [String(i), v] as [string, unknown])
        : Object.entries(value as Record<string, unknown>)
      : []
  );

  function primitiveText(v: unknown): string {
    if (typeof v === 'string') {
      // 完整显示字符串（日志 / 文本类消息不截断）；换行由 CSS 保留。
      return JSON.stringify(v);
    }
    return String(v);
  }

  function primitiveClass(v: unknown): string {
    if (v === null || v === undefined) return 'null';
    if (typeof v === 'number') return 'num';
    if (typeof v === 'boolean') return 'bool';
    return 'str';
  }
</script>

{#if isContainer}
  <details class="node" open={depth < 2}>
    <summary>
      {#if name}<span class="key">{name}</span>{/if}
      <span class="kind">{Array.isArray(value) ? `[${entries.length}]` : `{${entries.length}}`}</span>
      {#if value && typeof value === 'object' && '$truncated' in value && (value as { $truncated?: boolean }).$truncated}
        <span class="tag">{t('full.full-rest-b.jsonTree.truncatedPreview')}</span>
      {/if}
    </summary>
    <div class="kids">
      {#each entries as [k, v] (k)}
        <RosJsonTree value={v} name={k} depth={depth + 1} />
      {/each}
    </div>
  </details>
{:else}
  <div class="leaf">
    {#if name}<span class="key">{name}</span>{/if}
    <span class={primitiveClass(value)}>{primitiveText(value)}</span>
  </div>
{/if}

<style>
  .node {
    margin-left: 10px;
  }
  .node > summary {
    cursor: pointer;
    list-style-position: outside;
    line-height: 1.55;
  }
  .kids {
    margin-left: 12px;
    border-left: 1px solid #1c2a38;
    padding-left: 8px;
  }
  .leaf {
    margin-left: 10px;
    padding-left: 14px;
    line-height: 1.55;
    word-break: break-all;
  }
  .key {
    color: #9fc3e0;
    margin-right: 6px;
  }
  .kind {
    color: #6e889e;
    font-size: 11px;
  }
  .num {
    color: #7fb8ff;
  }
  .str {
    color: #8fe3a8;
  }
  .bool {
    color: #e7b06b;
  }
  .null {
    color: #8a8f98;
  }
  .tag {
    margin-left: 6px;
    padding: 0 4px;
    font-size: 10px;
    color: #e7b06b;
    border: 1px solid #5a4a26;
    border-radius: 3px;
  }
</style>
