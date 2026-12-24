<script lang="ts">
  /**
   * 重启飞控按钮（`MAV_CMD_PREFLIGHT_REBOOT_SHUTDOWN`(246) param1=1）。
   *
   * 为什么需要它：PX4 与 ArduPilot 的罗盘校准**做完之后必须重启才生效**，
   * 而以前只能提示「请重启飞控」——用户得自己去动作面板找，或者直接拔电。
   * 校准完就在手边的按钮比一句提示有用得多。
   *
   * **两步确认**：第一次点变成「再点一次确认重启」，3 秒不点自动复原。
   * 重启会中断当前的校准/任务，误触的代价不小，所以不做单击直达。
   *
   * 只发 param1=1，param2..4 保持 0 —— 服务端 `check_extra` 也只放行这一种
   * 组合（param2..4 非零会重启外设/IO 板，那不是地面站该做的事）。
   */
  import { onMount } from 'svelte';
  import { isBusy, sendCommand } from '../commandFeed';
  import { t } from '../../lib/i18n/lang.svelte';

  let { highlight = false }: { highlight?: boolean } = $props();

  let armed = $state(false);
  let busy = $state(false);
  let timer = 0;

  function disarm(): void {
    armed = false;
    window.clearTimeout(timer);
  }

  function click(): void {
    if (busy) return;
    if (!armed) {
      armed = true;
      timer = window.setTimeout(() => (armed = false), 3000);
      return;
    }
    disarm();
    sendCommand(246, { param1: 1 }, t('full.full-rest-b.reboot.label'));
  }

  onMount(() => {
    const t = window.setInterval(() => (busy = isBusy()), 250);
    return () => {
      window.clearInterval(t);
      window.clearTimeout(timer);
    };
  });
</script>

<button
  class="rb"
  class:armed
  class:hi={highlight}
  disabled={busy}
  title="MAV_CMD_PREFLIGHT_REBOOT_SHUTDOWN(246) param1=1"
  onclick={click}
>
  {armed ? t('full.full-rest-b.reboot.confirm') : t('full.full-rest-b.reboot.label')}
</button>

<style>
  .rb {
    padding: 6px 12px;
    background: #12202c;
    color: #cfe3f5;
    border: 1px solid #24303d;
    border-radius: 4px;
    cursor: pointer;
    font-size: 12px;
    white-space: nowrap;
  }
  .rb:hover:not(:disabled) {
    background: #182838;
  }
  .rb:disabled {
    opacity: 0.4;
    cursor: not-allowed;
  }
  /* 校准完成后必须重启：给它一个「该你了」的视觉权重 */
  .rb.hi {
    background: #3a2a10;
    border-color: #6d5220;
    color: #ffd479;
  }
  /* 已武装：变成告警色，让用户知道下一步是动作而不是再点一下看看 */
  .rb.armed {
    background: #3a1d1d;
    border-color: #7f3030;
    color: #ff9b9b;
  }
</style>
