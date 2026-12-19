<script lang="ts">
  /**
   * 飞控消息面板（对应 MP 的「消息」页）。
   *
   * 显示的是 **STATUSTEXT** —— 飞控对用户的回话：
   *   "Arming failed: PreArm: Check FS_THR_VALUE"
   *   "EKF3 variance"
   *   "Throttle armed"
   *
   * 这类消息不需要订阅 raw 就能收到（服务端单独转发），
   * 因为它们本来就是给人看的，不是给调试器看的。
   */
  import { onMount } from 'svelte';
  import {
    clearMessages,
    messages,
    messageVersion,
    onMessages,
    severityColor,
    severityName,
    type MessageEntry
  } from '../messagesFeed';

  /** 只显示这几个严重级别的（默认全部） */
  let minSeverity = $state(7);
  let keyword = $state('');
  let autoScroll = $state(true);

  /** 每收到一条就刷新一次（messagesFeed 是普通对象，不是 $state） */
  let tick = $state(0);
  let listEl: HTMLDivElement | undefined = $state();

  onMount(() => {
    const off = onMessages(() => {
      tick++;
      if (autoScroll) queueMicrotask(scrollToBottom);
    });
    messageVersion();
    return off;
  });

  function scrollToBottom(): void {
    if (!listEl) return;
    listEl.scrollTop = listEl.scrollHeight;
  }

  /** 严重程度 ≤ 阈值（0 最严重，所以"显示警告及以上"= severity <= 4） */
  const shown = $derived.by((): MessageEntry[] => {
    // 读一次 tick 建立依赖：messagesFeed 是普通对象，没有自己的响应式
    const v = tick;
    void v;
    const all = messages();
    const kw = keyword.trim().toLowerCase();
    return all.filter((m) => m.severity <= minSeverity && (kw === '' || m.text.toLowerCase().includes(kw)));
  });

  const counts = $derived.by(() => {
    const v = tick;
    void v;
    const all = messages();
    let bad = 0;
    for (const m of all) if (m.severity <= 3) bad++;
    return { total: all.length, bad };
  });

  function timeOf(t: number): string {
    if (t <= 0) return '--:--:--';
    const d = new Date(t * 1000);
    return (
      String(d.getHours()).padStart(2, '0') +
      ':' +
      String(d.getMinutes()).padStart(2, '0') +
      ':' +
      String(d.getSeconds()).padStart(2, '0')
    );
  }
</script>

<div class="msgs">
  <div class="tools">
    <select class="sev" value={String(minSeverity)} onchange={(e) => (minSeverity = Number(e.currentTarget.value))}>
      <option value="7">全部</option>
      <option value="6">信息及以上</option>
      <option value="5">注意及以上</option>
      <option value="4">警告及以上</option>
      <option value="3">错误及以上</option>
      <option value="2">严重及以上</option>
    </select>
    <input class="kw" type="search" placeholder="过滤文本" bind:value={keyword} />
    <label class="chk"><input type="checkbox" bind:checked={autoScroll} />跟随</label>
    <span class="grow"></span>
    <span class="cnt">
      {counts.total} 条{#if counts.bad > 0}<b class="bad"> · {counts.bad} 条错误+</b>{/if}
    </span>
    <button class="tb" onclick={clearMessages} disabled={counts.total === 0}>清空</button>
  </div>

  {#if shown.length === 0}
    <div class="empty">
      {#if counts.total === 0}
        还没有收到飞控消息。
        <br />
        <span class="dim">STATUSTEXT 会在解锁失败、EKF 异常、模式切换等时候出现；飞控正常时可能长时间没有消息。</span>
      {:else}
        当前过滤条件下没有匹配的消息（共 {counts.total} 条）。
      {/if}
    </div>
  {:else}
    <div class="list" bind:this={listEl}>
      {#each shown as m (m.id)}
        <div class="row" style:border-left-color={severityColor(m.severity)}>
          <span class="t">{timeOf(m.t)}</span>
          <span class="sevname" style:color={severityColor(m.severity)}>{severityName(m.severity)}</span>
          <span class="text">{m.text}</span>
          <span class="src">{m.sysid}/{m.compid}</span>
        </div>
      {/each}
    </div>
  {/if}
</div>

<style>
  .msgs {
    height: 100%;
    display: flex;
    flex-direction: column;
    font-size: 12px;
  }
  .tools {
    display: flex;
    align-items: center;
    gap: 6px;
    padding: 4px 6px;
    border-bottom: 1px solid #16222d;
    flex: 0 0 auto;
  }
  .sev,
  .kw {
    background: #0a1218;
    color: #cfe3f5;
    border: 1px solid #24303d;
    border-radius: 3px;
    font-size: 11px;
    padding: 2px 4px;
  }
  .kw {
    width: 9rem;
  }
  .chk {
    display: flex;
    align-items: center;
    gap: 3px;
    font-size: 11px;
    color: #8aa4bb;
  }
  .grow {
    flex: 1;
  }
  .cnt {
    font-size: 11px;
    color: #5d7486;
  }
  .cnt .bad {
    color: #ff6b6b;
  }
  .tb {
    background: #16222e;
    color: #cfe3f5;
    border: 1px solid #24303d;
    border-radius: 3px;
    font-size: 11px;
    padding: 2px 7px;
    cursor: pointer;
  }
  .tb:disabled {
    opacity: 0.4;
    cursor: not-allowed;
  }
  .empty {
    padding: 12px 10px;
    color: #8aa4bb;
    font-size: 11px;
    line-height: 1.7;
  }
  .dim {
    color: #5d7486;
  }
  .list {
    flex: 1;
    overflow-y: auto;
  }
  .row {
    display: grid;
    grid-template-columns: 5.2rem 3.2rem 1fr 3.4rem;
    gap: 6px;
    padding: 3px 6px;
    border-left: 2px solid transparent;
    border-bottom: 1px solid #0d161e;
    align-items: baseline;
  }
  .row:hover {
    background: #0d161e;
  }
  .t {
    color: #5d7486;
    font-family: ui-monospace, monospace;
    font-size: 11px;
  }
  .sevname {
    font-size: 11px;
    font-weight: 600;
  }
  .text {
    color: #c9d7e2;
    word-break: break-word;
  }
  .src {
    color: #3d4f5e;
    font-family: ui-monospace, monospace;
    font-size: 11px;
    text-align: right;
  }
</style>
