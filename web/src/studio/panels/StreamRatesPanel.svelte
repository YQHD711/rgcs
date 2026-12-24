<script lang="ts">
  /**
   * 消息流速率：**我们请求的 Hz vs 实际收到的 Hz**，逐条消息对比。
   *
   * ## 为什么不用 SRx_* 参数
   *
   * `SRx_*`（4.7+ 更名为 `MAVn_*`）是**开机时按组预置**的速率，改了要重启飞控才生效；
   * 而且它是 ArduPilot 的内部分组，GCS 不知道 `SR1_POSITION` 具体包含哪几条消息，
   * 按组只能对比总量。运行中逐条调整频率只有 `MAV_CMD_SET_MESSAGE_INTERVAL` 一条路。
   * 所以「目标频率」的真值是 `hello.streams` 那张表，不是飞控参数。
   *
   * ## 为什么逐消息比按组好
   *
   * 逐消息能直接看出「ATTITUDE 要 50 拿到 48」——这才是调流速率时真正要看的东西。
   *
   * 实际频率来自 `rawFeed.msgStats()`，**只在订阅了「原始消息」时才有**（不订阅不统计，
   * 这是不给正常使用付代价的设计）。
   */
  import { onMount } from 'svelte';
  import { msgStats } from '../rawFeed';
  import { streamState } from '../streamFeed';
  import { stats } from '../../state/telemetry';
  import { commandState, isBusy, sendCommand } from '../commandFeed';
  import { t } from '../../lib/i18n/lang.svelte';
  import type { MessageKey } from '../../lib/i18n/translate';

  /** 输入校验提示：存 key(+params)，切换语言后重新渲染。 */
  type UiText = { key: MessageKey; params?: Record<string, string | number> };
  function uiText(x: UiText | null): string {
    return x === null ? '' : t(x.key, x.params);
  }

  /**
   * MAV_CMD_SET_MESSAGE_INTERVAL —— 逐条消息控制频率。
   *
   * ArduPilot 4.0+ 与 PX4 都实现（PX4 在 MAVLink 模块里处理同一条命令）；
   * 两边的「参数表预置」路子完全不同（ArduPilot `SRx_*` / 4.7+ `MAVn_*`，
   * PX4 `MAV_n_MODE` + `MAV_n_RATE`），所以这里只走命令，不碰参数。
   */
  const CMD_SET_MESSAGE_INTERVAL = 511;

  /** 每行的编辑草稿（msgid → 输入的 Hz 文本）；没有草稿时显示当前请求值 */
  let editHz = $state<Record<number, string>>({});

  /**
   * 下发一条消息的新频率。
   *
   * Hz → 间隔微秒：ArduPilot 的 `cap_message_interval()` 会把超过 400 Hz 的请求夹回 400，
   * 所以在 UI 上就按 0.1–400 Hz 收口，越界的值不往下发（用户能立刻看到原因）。
   * 0 = 停发，对应 MAVLink 的 interval = -1。
   */
  function applyHz(row: Row, text: string): void {
    const hz = Number(text.trim());
    if (!Number.isFinite(hz) || hz < 0) {
      err = { key: 'full.full-rest-a.rates.err.negative', params: { name: row.name } };
      return;
    }
    if (hz > 400) {
      err = { key: 'full.full-rest-a.rates.err.max', params: { name: row.name } };
      return;
    }
    err = null;
    const interval = hz === 0 ? -1 : Math.round(1e6 / hz);
    const ok = sendCommand(
      CMD_SET_MESSAGE_INTERVAL,
      { param1: row.id, param2: interval },
      hz === 0
        ? t('full.full-rest-a.rates.cmd.stop', { name: row.name })
        : t('full.full-rest-a.rates.cmd.set', { name: row.name, hz })
    );
    if (ok) {
      const next = { ...editHz };
      delete next[row.id];
      editHz = next;
    }
  }

  let err = $state<UiText | null>(null);

  const REFRESH_MS = 500;

  interface Row {
    id: number;
    name: string;
    /** 我们请求的 Hz */
    want: number;
    /** 实际收到的 Hz；null = 没订阅/没收到 */
    got: number | null;
  }

  let rows = $state<Row[]>([]);
  /** 整体 RX 帧率（所有消息合计） */
  let totalHz = $state(0);
  /** 后端是否已发来真链路帧率；false 时不要拿页面快照 fps 冒充。 */
  let ratesKnown = $state(false);
  /** 页面内部调试计数：撤出顶栏后放这里（不是链路指标）。 */
  let pageDiag = $state({ fps: 0, seq: -1, drop: 0, seen: 0 });
  /** 是否订阅了原始消息（没订阅就没有 per-message 统计） */
  let subscribed = $state(false);

  function build(): void {
    const st = msgStats(performance.now());
    const byName = new Map(st.map((m) => [m.msg, m.hz]));
    subscribed = st.length > 0;
    rows = streamState.rows.map((r) => ({
      id: r.id,
      name: r.name,
      want: r.hz,
      got: byName.get(r.name) ?? null
    }));
    // 真实 MAVLink 总接收帧率（最近 1 秒窗口，stats 帧）；旧版后端没有时显示 —。
    totalHz = stats.linkRxFramesPerS;
    ratesKnown = stats.linkRatesKnown;
    pageDiag = {
      fps: Math.round(stats.fps),
      seq: stats.seq,
      drop: stats.dropFrames,
      seen: stats.seenCount
    };
  }

  /** 请求合计 —— 「我们把链路要求到了多少」 */
  const wantSum = $derived(rows.reduce((s, r) => s + r.want, 0));

  /**
   * 达成率低于 80% 的行。
   *
   * ArduPilot 的 `cap_message_interval()` 会夹紧超限请求（请求 50 拿到 40 是正常的），
   * 所以留 20% 余量；差得更多才说明链路真的不够。
   */
  function short(r: Row): boolean {
    return r.got !== null && r.want > 0 && r.got < r.want * 0.8;
  }

  onMount(() => {
    const timer = window.setInterval(build, REFRESH_MS);
    build();
    return () => window.clearInterval(timer);
  });
</script>

<div class="sr">
  <div class="hdr">
    <b>{t('full.full-rest-a.rates.title')}</b>
    <span class="dim">{t('full.full-rest-a.rates.subtitle')}</span>
    <span class="grow"></span>
    <span class="dim">
      {t('full.full-rest-a.rates.overallRx', { rate: ratesKnown ? totalHz.toFixed(0) + ' Hz' : '—' })}
    </span>
  </div>

  <div class="warn">
    <strong>{t('full.full-rest-a.rates.warnStrong')}</strong>{t('full.full-rest-a.rates.warnAfter')}
  </div>
  <div class="hint">
    {t('full.full-rest-a.rates.hint1')}<code>MAV_CMD_SET_MESSAGE_INTERVAL</code>{t('full.full-rest-a.rates.hint2')}<b>
      {t('full.full-rest-a.rates.hint3')}
    </b>{t('full.full-rest-a.rates.hint4')}<b>{t('full.full-rest-a.rates.hint5')}</b>{t(
      'full.full-rest-a.rates.hint6'
    )}<code>SRx_</code>{t('full.full-rest-a.rates.hint7')}<code>MAVn_</code>{t('full.full-rest-a.rates.hint8')}<code>
      MAV_n_MODE
    </code>
    / <code>MAV_n_RATE</code>{t('full.full-rest-a.rates.hint9')}
  </div>

  {#if rows.length === 0}
    <div class="empty">
      {streamState.loaded ? t('full.full-rest-a.rates.empty.loaded') : t('full.full-rest-a.rates.empty.noHello')}
    </div>
  {:else}
    {#if !subscribed}
      <div class="hint">
        <b>{t('full.full-rest-a.rates.needSubStrong')}</b>
        {t('full.full-rest-a.rates.needSubBody')}
      </div>
    {/if}

    <div class="thead">
      <span>{t('full.full-rest-a.rates.col.message')}</span>
      <span class="r">{t('full.full-rest-a.rates.col.want')}</span>
      <span class="r">{t('full.full-rest-a.rates.col.edit')}</span>
      <span class="r">{t('full.full-rest-a.rates.col.actual')}</span>
      <span class="r">{t('full.full-rest-a.rates.col.rate')}</span>
    </div>
    {#each rows as r (r.id)}
      <div class="row" class:bad={short(r)}>
        <span class="nm" title={'msgid ' + r.id}>{r.name}</span>
        <span class="r want">{r.want.toFixed(0)} Hz</span>
        <!-- 改这一条：MAV_CMD_SET_MESSAGE_INTERVAL（4.6+ 之后逐条控制频率只有这条路） -->
        <span class="r edit">
          <input
            class="hz"
            type="text"
            inputmode="decimal"
            placeholder={String(r.want)}
            value={editHz[r.id] ?? ''}
            title={t('full.full-rest-a.rates.edit.title')}
            oninput={(e) => (editHz = { ...editHz, [r.id]: (e.currentTarget as HTMLInputElement).value })}
            onkeydown={(e) => {
              if (e.key === 'Enter') applyHz(r, (e.currentTarget as HTMLInputElement).value);
            }}
          />
        </span>
        <span class="r got">{r.got === null ? '—' : r.got.toFixed(0) + ' Hz'}</span>
        <span class="r pct">
          {#if r.got === null}
            —
          {:else}
            {Math.round((r.got / Math.max(0.001, r.want)) * 100)}%
          {/if}
        </span>
      </div>
    {/each}
    {#if err !== null}<div class="err">{uiText(err)}</div>{/if}
    {#if commandState.last !== null}
      <div class="dim">
        {t('full.full-rest-a.rates.last.label', { label: commandState.last.label })}
        {#if commandState.last.error !== ''}{t('full.full-rest-a.rates.last.failed', {
            error: commandState.last.error
          })}{/if}
        {#if isBusy()}{t('full.full-rest-a.rates.last.busy')}{/if}
      </div>
    {/if}

    <div class="sum">
      {t('full.full-rest-a.rates.sum.before')}<b>{wantSum.toFixed(0)} Hz</b>{t('full.full-rest-a.rates.sum.mid')}<b>
        {ratesKnown ? totalHz.toFixed(0) + ' Hz' : '—'}
      </b>
      {#if subscribed && totalHz > 0}
        <span class="dim">{t('full.full-rest-a.rates.sum.note')}</span>
      {/if}
    </div>
    <div class="pagediag">
      {t('full.full-rest-a.rates.diag', {
        fps: pageDiag.fps,
        seq: pageDiag.seq < 0 ? '—' : pageDiag.seq,
        drop: pageDiag.drop,
        seen: pageDiag.seen
      })}
    </div>
  {/if}
</div>

<style>
  .sr {
    height: 100%;
    overflow: auto;
    padding: 8px;
    font-size: 12px;
    display: flex;
    flex-direction: column;
    gap: 6px;
  }
  .hdr {
    display: flex;
    align-items: baseline;
    gap: 8px;
  }
  .dim {
    color: #5d7486;
    font-size: 11px;
  }
  .pagediag {
    color: #4d6373;
    font-size: 10px;
    border-top: 1px dashed #14222d;
    padding-top: 4px;
  }
  .grow {
    flex: 1;
  }
  .warn {
    font-size: 11px;
    color: #d9a441;
    background: #2a2113;
    border: 1px solid #4a3a1d;
    border-radius: 4px;
    padding: 6px 8px;
    line-height: 1.6;
    font-family: ui-sans-serif, system-ui, 'PingFang SC', 'Microsoft YaHei', sans-serif;
  }
  .warn strong {
    color: #ffd479;
  }
  .hint {
    font-size: 11px;
    color: #8aa4bb;
    background: #0d1a22;
    border-left: 3px solid #4aa3ff;
    padding: 5px 8px;
    line-height: 1.65;
  }
  .hint b {
    color: #cfe3f5;
  }
  .empty {
    color: #8aa4bb;
    font-size: 11px;
    padding: 6px 0;
  }
  .thead,
  .row {
    display: grid;
    /* 名字列弹性，剩下四列固定：请求 / 改 / 实际 / 达成。
       「改」那列给 4.2rem —— 要放得下三位数 + 输入框内边距 */
    grid-template-columns: 1fr 3.6rem 4.4rem 3.6rem 3rem;
    gap: 6px;
    align-items: baseline;
    padding: 2px 4px;
  }
  .thead {
    color: #4d6373;
    font-size: 11px;
    border-bottom: 1px solid #101a24;
  }
  .row {
    border-bottom: 1px solid #0d161e;
  }
  .row.bad {
    background: #2a1414;
  }
  .r {
    text-align: right;
    font-family: ui-monospace, monospace;
    font-size: 11px;
  }
  .nm {
    color: #c9d7e2;
    font-size: 11px;
  }
  .want {
    color: #8aa4bb;
  }
  /* 频率编辑框：紧跟「请求」列，宽度够写三位数 */
  .hz {
    width: 100%;
    box-sizing: border-box;
    padding: 1px 4px;
    border: 1px solid #1d3a52;
    border-radius: 3px;
    background: #0a1620;
    color: #cfe3f3;
    font:
      11px/1.4 ui-monospace,
      monospace;
    text-align: right;
  }
  .hz:focus {
    outline: none;
    border-color: #35a0e0;
  }
  .err {
    color: #ff8c8c;
    font-size: 11px;
    padding: 3px 4px;
  }
  .got {
    color: #35d07f;
  }
  .row.bad .got {
    color: #ff8c8c;
  }
  .pct {
    color: #5d7486;
    font-size: 11px;
  }
  .row.bad .pct {
    color: #ff8c8c;
  }
  .sum {
    font-size: 11px;
    color: #8aa4bb;
    margin-top: 4px;
  }
  .sum b {
    color: #c9d7e2;
    font-family: ui-monospace, monospace;
  }
</style>
