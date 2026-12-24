<script lang="ts">
  /**
   * MAVLink Console：通过 SERIAL_CONTROL 直通飞控 shell（ArduPilot nsh / PX4 nsh）。
   *
   * 服务端不做命令白名单：所有命令原样透传（只拒绝空命令与待发送队列已满）。
   *
   * 滚动行为：新输出到来时只有用户本来就在底部才自动跟随；
   * 用户上滑查看历史后保持位置，并给出「有新输出 ↓」提示，不再每 250 ms 把滚动条抢回底部。
   */
  import { onMount } from 'svelte';
  import { consoleState, requestConsoleClear, requestConsoleExec } from '../consoleFeed';
  import { isPx4Now } from '../autopilotStore.svelte';
  import { detectDshotShellCaps, isModernDshotShell } from '../dshotShell';
  import { t } from '../../lib/i18n/lang.svelte';

  interface ConsoleDenied {
    cmd: string;
    reason: string;
  }

  interface ConsoleSnap {
    text: string;
    denied: ConsoleDenied | null;
    error: string;
    available: boolean;
  }

  let snap = $state<ConsoleSnap>({
    text: '',
    denied: null,
    error: '',
    available: false
  });

  let input = $state('');
  let outEl: HTMLPreElement | undefined = $state();
  let follow = $state(true);
  let hasNew = $state(false);
  let prevText = '';

  const px4 = $derived(isPx4Now());
  /** 内嵌 code 里的长标识符：用常量保持标签内无多余空白（美化工具不会拆行） */
  const CODE_DSHOT_STATUS = 'dshot status';
  const CODE_MAV_CMD = 'MAV_CMD_CONFIGURE_ACTUATOR(311)';
  const CODE_UNRECOGNIZED = 'unrecognized flag';
  const QUICK = $derived(
    px4
      ? ['help', 'dshot status', 'param show DSHOT*', 'param show PASSTHRU*', 'ver']
      : ['help', 'status', 'dmesg', 'param show ARMING_CHECK', 'mission', 'rally', 'fence']
  );
  // 从 dshot 模块打印的用法块识别出新版固件（≥ 1.18，只剩 start / telemetry / stop / status）
  const dshotModernFw = $derived(px4 && isModernDshotShell(detectDshotShellCaps(snap.text)));

  function sameDenied(a: ConsoleDenied | null, b: ConsoleDenied | null): boolean {
    if (a === b) return true;
    if (a === null || b === null) return false;
    return a.cmd === b.cmd && a.reason === b.reason;
  }

  function refresh(): void {
    // 只在内容真的变化时替换快照：否则 250 ms 一次的轮询会让滚动 effect 反复触发
    if (
      snap.text === consoleState.text &&
      snap.error === consoleState.error &&
      snap.available === consoleState.available &&
      sameDenied(snap.denied, consoleState.denied)
    ) {
      return;
    }
    snap = {
      text: consoleState.text,
      denied: consoleState.denied ? { ...consoleState.denied } : null,
      error: consoleState.error,
      available: consoleState.available
    };
  }

  function exec(): void {
    const c = input.trim();
    if (c === '') return;
    if (requestConsoleExec(c)) {
      input = '';
      refresh();
    }
  }

  function onScroll(): void {
    if (!outEl) return;
    const gap = outEl.scrollHeight - outEl.scrollTop - outEl.clientHeight;
    follow = gap <= 24;
    if (follow) hasNew = false;
  }

  function scrollToBottom(): void {
    if (outEl) outEl.scrollTop = outEl.scrollHeight;
    follow = true;
    hasNew = false;
  }

  onMount(() => {
    const timer = window.setInterval(refresh, 250);
    refresh();
    return () => window.clearInterval(timer);
  });

  $effect(() => {
    const text = snap.text;
    if (text === prevText || outEl === undefined) return;
    const old = prevText;
    prevText = text;
    if (text === '') {
      // 清屏：回到顶部并恢复自动跟随
      outEl.scrollTop = 0;
      follow = true;
      hasNew = false;
      return;
    }
    const appended = old !== '' && text.length >= old.length;
    if (appended) {
      if (follow) {
        outEl.scrollTop = outEl.scrollHeight;
        hasNew = false;
      } else {
        hasNew = true;
      }
    } else if (follow) {
      // 新会话/替换后的首段输出
      outEl.scrollTop = outEl.scrollHeight;
      hasNew = false;
    }
  });
</script>

<div class="cs">
  <div class="hdr">
    <b>{t('full.full-rest-b.console.title')}</b>
    <span class="dim">SERIAL_CONTROL · nsh</span>
    {#if !snap.available}<span class="dim">{t('full.full-rest-b.console.unavailable')}</span>{/if}
    <span class="grow"></span>
    {#if !follow || hasNew}
      <button class="tb follow" onclick={scrollToBottom}>
        {hasNew ? t('full.full-rest-b.console.newOutput') : t('full.full-rest-b.console.backToBottom')}
      </button>
    {:else}
      <span class="dim">{t('full.full-rest-b.console.autoScroll')}</span>
    {/if}
    <button
      class="tb"
      disabled={!snap.available}
      onclick={() => {
        requestConsoleClear();
        scrollToBottom();
        refresh();
      }}
    >
      {t('full.full-rest-b.console.clear')}
    </button>
  </div>

  {#if snap.error}<div class="warn">{snap.error}</div>{/if}

  <pre class="out" bind:this={outEl} onscroll={onScroll}>{snap.text || t('full.full-rest-b.console.emptyOutput')}</pre>

  {#if snap.denied}
    <div class="denied">
      <b>{t('full.full-rest-b.console.deniedPrefix')}</b>{snap.denied.reason}
      {#if snap.denied.cmd}<code>{snap.denied.cmd}</code>{/if}
    </div>
  {/if}

  <div class="quick">
    {#each QUICK as q (q)}
      <button
        class="tb"
        disabled={!snap.available}
        onclick={() => {
          if (requestConsoleExec(q)) refresh();
        }}
      >
        {q}
      </button>
    {/each}
  </div>

  <div class="inrow">
    <input
      bind:value={input}
      placeholder={px4 ? t('full.full-rest-b.console.placeholderPx4') : t('full.full-rest-b.console.placeholderOther')}
      onkeydown={(e) => {
        if (e.key === 'Enter') exec();
      }}
      disabled={!snap.available}
    />
    <button class="tb primary" onclick={exec} disabled={!snap.available}>{t('full.full-rest-b.console.send')}</button>
  </div>

  <div class="note">
    {t('full.full-rest-b.console.note.introA')}<code>SERIAL_CONTROL</code>{t('full.full-rest-b.console.note.introB')}
    <code>param set</code> / <code>reboot</code> / <code>format</code>{t('full.full-rest-b.console.note.dangerSuffix')}
    {#if px4}
      {t('full.full-rest-b.console.note.px4A')}<code>dshot</code>{t('full.full-rest-b.console.note.px4B')}
      <code>{CODE_DSHOT_STATUS}</code> / <code>start</code> / <code>stop</code> / <code>telemetry</code>{t(
        'full.full-rest-b.console.note.px4C'
      )}
      <code>{CODE_MAV_CMD}</code>{t('full.full-rest-b.console.note.px4D')}<code>dshot reverse</code> /
      <code>normal</code>
      /
      <code>save</code> / <code>beep1</code> / <code>esc_info</code>{t('full.full-rest-b.console.note.px4E')}
    {/if}
  </div>
  {#if dshotModernFw}
    <div class="warn">
      {t('full.full-rest-b.console.note.modernA')}<code>dshot</code>{t('full.full-rest-b.console.note.modernB')}
      <code>{CODE_UNRECOGNIZED}</code>{t('full.full-rest-b.console.note.modernC')}
    </div>
  {/if}
</div>

<style>
  .cs {
    height: 100%;
    overflow: hidden;
    padding: 8px;
    font-size: 12px;
    display: flex;
    flex-direction: column;
    gap: 6px;
  }
  .hdr {
    display: flex;
    align-items: center;
    gap: 6px;
  }
  .grow {
    flex: 1;
  }
  .dim {
    color: #5d7486;
    font-size: 11px;
  }
  .warn {
    font-size: 11px;
    color: #ff8f8f;
    background: #2a1414;
    border: 1px solid #4a1d1d;
    border-radius: 3px;
    padding: 4px 7px;
  }
  .out {
    flex: 1;
    min-height: 8rem;
    margin: 0;
    padding: 6px 8px;
    overflow: auto;
    background: #0b131a;
    border: 1px solid #16222d;
    border-radius: 4px;
    color: #cfe3f5;
    font-family: ui-monospace, monospace;
    font-size: 11px;
    line-height: 1.5;
    white-space: pre-wrap;
  }
  .denied code {
    color: #cfe3f5;
    font-family: ui-monospace, monospace;
  }
  .denied {
    background: #2a1414;
    border: 1px solid #4a1d1d;
    border-radius: 4px;
    padding: 6px 8px;
    color: #ff9b9b;
  }
  .quick {
    display: flex;
    flex-wrap: wrap;
    gap: 4px;
  }
  .inrow {
    display: flex;
    gap: 4px;
  }
  .inrow input {
    flex: 1;
    padding: 3px 6px;
    background: #0a1218;
    color: #cfe3f5;
    border: 1px solid #24303d;
    border-radius: 3px;
    font-family: ui-monospace, monospace;
    font-size: 12px;
  }
  .tb {
    padding: 2px 8px;
    background: #16222e;
    color: #cfe3f5;
    border: 1px solid #24303d;
    border-radius: 3px;
    font-size: 11px;
    cursor: pointer;
  }
  .tb.primary {
    background: #173a2a;
    border-color: #24503a;
    color: #b8f0cf;
  }
  .tb:disabled {
    opacity: 0.45;
    cursor: default;
  }
  .tb.follow {
    background: #1d3a52;
    border-color: #2f5f86;
    color: #cfe8ff;
  }
  .note {
    font-size: 11px;
    color: #5d7486;
    line-height: 1.6;
  }
</style>
