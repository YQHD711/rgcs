<script lang="ts">
  /**
   * 内置 ROS 2 数据源（拓展版）：连接 Foxglove Bridge（只读），在 RGCS 内部完成
   * Topic/Schema 浏览、订阅、Raw JSON 树与数值曲线绘制，不依赖外部 Foxglove Studio。
   */
  import { onMount } from 'svelte';
  import RosJsonTree from './RosJsonTree.svelte';
  import RosRichView from './RosRichView.svelte';
  import {
    rosState,
    requestRosGet,
    requestRosConnect,
    requestRosDisconnect,
    requestRosSubscribe,
    collectNumericLeaves,
    getAtPath,
    formatRosTime,
    richKindForSchema,
    richKindLabel,
    textKindForSchema,
    textKindLabel,
    type RosRichMessage,
    type RosChannel,
    type RosMessage,
    type RosSample,
    type RosNumericLeaf
  } from '../rosFeed';
  import { t } from '../../lib/i18n/lang.svelte';
  import type { MessageKey } from '../../lib/i18n/translate';

  /** 本地错误：存 key(+params) 以便切换语言后重新渲染；命令错误由 rosFeed 提供原文。 */
  type UiText = { key: MessageKey; params?: Record<string, string | number> } | { raw: string };
  function uiText(x: UiText | null): string {
    if (x === null) return '';
    return 'key' in x ? t(x.key, x.params) : x.raw;
  }

  interface Snap {
    available: boolean;
    url: string;
    status: string;
    error: string;
    serverName: string;
    channelCount: number;
    subscribed: number[];
    droppedFrames: number;
    channels: RosChannel[];
    latest: Record<number, RosMessage>;
    samples: Record<number, RosSample[]>;
    decodeErrors: Record<number, string>;
    rich: Record<number, RosRichMessage>;
    richErrors: Record<number, string>;
    commandError: string;
  }

  interface PlotLine {
    path: string;
    color: string;
    points: string;
    last: number;
    lastX: number;
    lastY: number;
    visible: boolean;
  }
  interface PlotData {
    lines: PlotLine[];
    yMin: number;
    yMax: number;
    sampleCount: number;
  }

  const COLORS = ['#4ea1ff', '#ffb347', '#7ee787', '#ff7b9c'];
  const W = 600,
    H = 200,
    PAD_L = 52,
    PAD_R = 12,
    PAD_T = 12,
    PAD_B = 22;

  let snap = $state<Snap>(emptySnap());
  let urlInput = $state('ws://127.0.0.1:8765');
  let filter = $state('');
  let selectedId = $state<number | null>(null);
  let detailTab = $state<'rich' | 'raw' | 'plot'>('raw');
  let leaves = $state<RosNumericLeaf[]>([]);
  let leafFilter = $state('');
  let plotPaths = $state<string[]>([]);
  let plot = $state<PlotData>({ lines: [], yMin: 0, yMax: 1, sampleCount: 0 });
  let localError = $state<UiText | null>(null);
  let rxTick = $state(0);

  function emptySnap(): Snap {
    return {
      available: false,
      url: '',
      status: 'idle',
      error: '',
      serverName: '',
      channelCount: 0,
      subscribed: [],
      droppedFrames: 0,
      channels: [],
      latest: {},
      samples: {},
      decodeErrors: {},
      rich: {},
      richErrors: {},
      commandError: ''
    };
  }

  let filteredChannels = $derived(
    snap.channels.filter((c) => {
      const f = filter.trim().toLowerCase();
      if (f === '') return true;
      return (c.topic + ' ' + c.schemaName + ' ' + c.encoding).toLowerCase().includes(f);
    })
  );
  let selectedChannel = $derived(snap.channels.find((c) => c.id === selectedId) ?? null);
  let selectedLatest = $derived(selectedId !== null ? (snap.latest[selectedId] ?? null) : null);
  let selectedRichKind = $derived(selectedChannel ? richKindForSchema(selectedChannel.schemaName) : null);
  let selectedTextKind = $derived(selectedChannel ? textKindForSchema(selectedChannel.schemaName) : null);
  let richTabLabel = $derived(
    selectedRichKind
      ? richKindLabel(selectedRichKind)
      : selectedTextKind
        ? textKindLabel(selectedTextKind)
        : t('full.full-rest-a.ros.rich.fallback')
  );
  let selectedRich = $derived(selectedId !== null ? (snap.rich[selectedId] ?? null) : null);
  let filteredLeaves = $derived(
    leafFilter.trim() === ''
      ? leaves
      : leaves.filter((l) => l.path.toLowerCase().includes(leafFilter.trim().toLowerCase()))
  );

  function buildPlot(id: number | null): PlotData {
    if (id === null || plotPaths.length === 0) return { lines: [], yMin: 0, yMax: 1, sampleCount: 0 };
    const samples = rosState.samples[id] ?? [];
    const collected = plotPaths.map((path, idx) => {
      const pts: { x: number; v: number }[] = [];
      samples.forEach((s, i) => {
        const v = getAtPath(s.value, path);
        if (v !== null) pts.push({ x: i, v });
      });
      return { path, color: COLORS[idx % COLORS.length], pts };
    });
    const all: number[] = collected.flatMap((c) => c.pts.map((p) => p.v));
    if (all.length === 0) return { lines: [], yMin: 0, yMax: 1, sampleCount: samples.length };
    let yMin = Math.min(...all);
    let yMax = Math.max(...all);
    if (yMin === yMax) {
      const pad = Math.abs(yMin) * 0.05 || 1;
      yMin -= pad;
      yMax += pad;
    } else {
      const pad = (yMax - yMin) * 0.08;
      yMin -= pad;
      yMax += pad;
    }
    const maxIdx = Math.max(1, samples.length - 1);
    const xOf = (i: number): number => PAD_L + (i / maxIdx) * (W - PAD_L - PAD_R);
    const yOf = (v: number): number => PAD_T + (1 - (v - yMin) / (yMax - yMin)) * (H - PAD_T - PAD_B);
    const lines: PlotLine[] = collected.map((c) => {
      const lastPt = c.pts.length > 0 ? c.pts[c.pts.length - 1] : null;
      return {
        path: c.path,
        color: c.color,
        points: c.pts.map((p) => `${xOf(p.x).toFixed(1)},${yOf(p.v).toFixed(1)}`).join(' '),
        last: lastPt ? lastPt.v : NaN,
        lastX: lastPt ? xOf(lastPt.x) : 0,
        lastY: lastPt ? yOf(lastPt.v) : 0,
        visible: c.pts.length > 0
      };
    });
    return { lines, yMin, yMax, sampleCount: samples.length };
  }

  function refresh(): void {
    const channels = rosState.channels.map((c) => ({ ...c }));
    if (selectedId !== null && !channels.some((c) => c.id === selectedId)) {
      selectedId = null;
      plotPaths = [];
      leaves = [];
    }
    snap = {
      available: rosState.available,
      url: rosState.url,
      status: rosState.status,
      error: rosState.error,
      serverName: rosState.serverName,
      channelCount: rosState.channelCount,
      subscribed: [...rosState.subscribed],
      droppedFrames: rosState.droppedFrames,
      channels,
      latest: { ...rosState.latest },
      samples: rosState.samples,
      decodeErrors: { ...rosState.decodeErrors },
      rich: { ...rosState.rich },
      richErrors: { ...rosState.richErrors },
      commandError: rosState.commandError
    };
    if (selectedId !== null) {
      const msg = rosState.latest[selectedId];
      leaves = msg ? collectNumericLeaves(msg.value, 400, 48) : [];
      plot = buildPlot(selectedId);
    } else {
      leaves = [];
      plot = { lines: [], yMin: 0, yMax: 1, sampleCount: 0 };
    }
    rxTick += 1;
    void rxTick;
  }

  function refreshAll(): void {
    localError = null;
    requestRosGet();
  }

  function connect(): void {
    localError = null;
    if (!requestRosConnect(urlInput))
      localError = rosState.commandError ? { raw: rosState.commandError } : { key: 'full.full-rest-a.ros.err.connect' };
  }

  function disconnect(): void {
    localError = null;
    requestRosDisconnect();
  }

  function toggleSub(ch: RosChannel, enabled: boolean): void {
    localError = null;
    if (!requestRosSubscribe(ch.id, enabled))
      localError = rosState.commandError
        ? { raw: rosState.commandError }
        : { key: 'full.full-rest-a.ros.err.subscribe' };
    setTimeout(refresh, 80);
  }

  function selectChannel(id: number): void {
    if (selectedId === id) return;
    selectedId = id;
    plotPaths = [];
    leafFilter = '';
    const ch = rosState.channels.find((c) => c.id === id);
    const schema = ch?.schemaName ?? '';
    detailTab = richKindForSchema(schema) || textKindForSchema(schema) ? 'rich' : 'raw';
    refresh();
  }

  function togglePath(path: string, checked: boolean): void {
    localError = null;
    if (checked) {
      if (!plotPaths.includes(path)) {
        if (plotPaths.length >= 4) {
          localError = { key: 'full.full-rest-a.ros.err.maxCurves' };
          return;
        }
        plotPaths = [...plotPaths, path];
      }
    } else {
      plotPaths = plotPaths.filter((p) => p !== path);
    }
    refresh();
  }

  function fmtNum(v: number): string {
    if (!Number.isFinite(v)) return '—';
    if (v === 0) return '0';
    const a = Math.abs(v);
    if (a >= 1e6 || a < 1e-4) return v.toExponential(3);
    return Number(v.toFixed(4)).toString();
  }

  function statusText(status: string): string {
    switch (status) {
      case 'connected':
        return t('full.full-rest-a.ros.status.connected');
      case 'connecting':
        return t('full.full-rest-a.ros.status.connecting');
      case 'reconnecting':
        return t('full.full-rest-a.ros.status.reconnecting');
      case 'error':
        return t('full.full-rest-a.ros.status.error');
      default:
        return t('full.full-rest-a.ros.status.disconnected');
    }
  }

  onMount(() => {
    if (rosState.url) urlInput = rosState.url;
    refresh();
    requestRosGet();
    const timer = window.setInterval(refresh, 200);
    return () => window.clearInterval(timer);
  });
</script>

<div class="ros">
  <div class="hdr">
    <b>{t('full.full-rest-a.ros.hdr.title')}</b>
    <span class="dim">{t('full.full-rest-a.ros.hdr.subtitle')}</span>
    <span
      class="badge"
      class:ok={snap.status === 'connected'}
      class:warn={snap.status === 'reconnecting' || snap.status === 'error'}
    >
      {statusText(snap.status)}
    </span>
    {#if snap.serverName}<span class="dim">bridge: {snap.serverName}</span>{/if}
    {#if snap.status === 'connected'}
      <span class="dim">
        {t('full.full-rest-a.ros.hdr.stats', {
          channels: snap.channelCount,
          subscribed: snap.subscribed.length,
          dropped: snap.droppedFrames
        })}
      </span>
    {/if}
    <span class="grow"></span>
    {#if !snap.available}<span class="dim">{t('full.full-rest-a.ros.hdr.editionOnly')}</span>{/if}
  </div>

  <div class="row">
    <input
      class="grow mono"
      bind:value={urlInput}
      placeholder={t('full.full-rest-a.ros.url.placeholder')}
      disabled={snap.status === 'connected' || snap.status === 'connecting'}
      onkeydown={(e) => {
        if (e.key === 'Enter' && snap.status !== 'connected' && snap.status !== 'connecting') connect();
      }}
    />
    {#if snap.status === 'connected' || snap.status === 'reconnecting'}
      <button class="tb danger" onclick={disconnect} disabled={!snap.available}>
        {t('full.full-rest-a.ros.disconnect')}
      </button>
    {:else}
      <button class="tb primary" onclick={connect} disabled={!snap.available || snap.status === 'connecting'}>
        {t('full.full-rest-a.ros.connect')}
      </button>
    {/if}
    <button class="tb" onclick={refreshAll} disabled={!snap.available}>{t('full.full-rest-a.ros.refresh')}</button>
  </div>
  <div class="note">
    {t('full.full-rest-a.ros.note1')}<code>foxglove_bridge</code>{t('full.full-rest-a.ros.note2')}<code>
      ros2 launch foxglove_bridge foxglove_bridge_launch.xml
    </code>{t('full.full-rest-a.ros.note3')}<code>ros2msg</code>{t('full.full-rest-a.ros.note4')}<code>ros2idl</code>{t(
      'full.full-rest-a.ros.note5'
    )}
  </div>
  {#if localError !== null || snap.commandError || snap.error}<div class="warn">
      {localError !== null ? uiText(localError) : snap.commandError || snap.error}
    </div>{/if}

  {#if snap.channels.length === 0}
    <div class="empty">
      {#if snap.status === 'connecting' || snap.status === 'reconnecting'}
        {t('full.full-rest-a.ros.empty.connecting')}
      {:else if snap.status === 'connected'}
        {t('full.full-rest-a.ros.empty.connectedNoChannels')}
      {:else}
        {t('full.full-rest-a.ros.empty.disconnected')}
      {/if}
    </div>
  {:else}
    <div class="main">
      <div class="left">
        <div class="row">
          <input class="grow" bind:value={filter} placeholder={t('full.full-rest-a.ros.filter.placeholder')} />
          <span class="dim">{filteredChannels.length}/{snap.channels.length}</span>
        </div>
        <div class="list">
          {#each filteredChannels as ch (ch.id)}
            <div
              class="chan"
              class:sel={selectedId === ch.id}
              role="button"
              tabindex="0"
              onclick={() => selectChannel(ch.id)}
              onkeydown={(e) => {
                if (e.key === 'Enter' || e.key === ' ') {
                  e.preventDefault();
                  selectChannel(ch.id);
                }
              }}
            >
              <input
                type="checkbox"
                title={t('full.full-rest-a.ros.sub.title')}
                checked={snap.subscribed.includes(ch.id)}
                onclick={(e) => e.stopPropagation()}
                onchange={(e) => toggleSub(ch, e.currentTarget.checked)}
              />
              <div class="cmeta">
                <div class="topic" class:hasErr={Boolean(snap.decodeErrors[ch.id])}>{ch.topic}</div>
                <div class="dim small">
                  {ch.schemaName || t('full.full-rest-a.ros.noSchemaParen')} · {ch.encoding}{ch.schemaEncoding
                    ? ` / ${ch.schemaEncoding}`
                    : ''}
                </div>
              </div>
              <div class="count" title={t('full.full-rest-a.ros.count.title')}>{ch.messageCount}</div>
            </div>
          {/each}
          {#if filteredChannels.length === 0}<div class="dim pad">{t('full.full-rest-a.ros.noMatchChannels')}</div>{/if}
        </div>
      </div>

      <div class="right">
        {#if selectedChannel}
          <div class="row detailHdr">
            <b class="mono">{selectedChannel.topic}</b>
            <span class="dim">
              {selectedChannel.schemaName || t('full.full-rest-a.ros.noSchema')} · {selectedChannel.encoding}{selectedChannel.schemaEncoding
                ? ` / ${selectedChannel.schemaEncoding}`
                : ''}
            </span>
            <span class="grow"></span>
            {#if selectedRichKind || selectedTextKind}
              <button class="tb" class:on={detailTab === 'rich'} onclick={() => (detailTab = 'rich')}>
                {richTabLabel}
              </button>
            {/if}
            <button class="tb" class:on={detailTab === 'raw'} onclick={() => (detailTab = 'raw')}>
              {t('full.full-rest-a.ros.tab.raw')}
            </button>
            <button class="tb" class:on={detailTab === 'plot'} onclick={() => (detailTab = 'plot')}>
              {t('full.full-rest-a.ros.tab.plot')}
            </button>
          </div>
          {#if snap.decodeErrors[selectedChannel.id]}
            <div class="warn">
              {t('full.full-rest-a.ros.decode.error', { error: snap.decodeErrors[selectedChannel.id] })}
            </div>
          {/if}

          {#if detailTab === 'rich'}
            <div class="richPane">
              <RosRichView
                schemaName={selectedChannel.schemaName}
                rich={selectedRich}
                error={snap.richErrors[selectedChannel.id] ?? ''}
                latestValue={selectedLatest?.value ?? null}
              />
            </div>
          {:else if detailTab === 'raw'}
            {#if selectedLatest}
              <div class="row metaRow">
                <span class="dim">
                  seq {selectedLatest.seq} · {formatRosTime(selectedLatest.timestampNs)} · {selectedLatest.timestampNs} ns
                </span>
                {#if selectedLatest.truncated}<span class="tag">{t('full.full-rest-a.ros.tag.truncated')}</span>{/if}
                {#if !snap.subscribed.includes(selectedChannel.id)}<span class="tag warnTag">
                    {t('full.full-rest-a.ros.tag.unsubscribed')}
                  </span>{/if}
              </div>
              <div class="raw"><RosJsonTree value={selectedLatest.value} /></div>
            {:else}
              <div class="empty">
                {#if snap.subscribed.includes(selectedChannel.id)}
                  {t('full.full-rest-a.ros.empty.waiting')}
                {:else}
                  {t('full.full-rest-a.ros.empty.tick')}
                {/if}
              </div>
            {/if}
          {:else}
            {#if !selectedLatest}
              <div class="empty">{t('full.full-rest-a.ros.empty.noMessages')}</div>
            {:else}
              <div class="plotWrap">
                <div class="leaves">
                  <div class="secH">{t('full.full-rest-a.ros.leaves.title')}</div>
                  <input
                    class="leafFilter"
                    bind:value={leafFilter}
                    placeholder={t('full.full-rest-a.ros.leaves.placeholder')}
                  />
                  <div class="leafList">
                    {#each filteredLeaves as leaf (leaf.path)}
                      <label class="leafRow" title={leaf.path}>
                        <input
                          type="checkbox"
                          checked={plotPaths.includes(leaf.path)}
                          onchange={(e) => togglePath(leaf.path, e.currentTarget.checked)}
                        />
                        <span class="mono leafPath">{leaf.path}</span>
                        <span class="leafVal">{fmtNum(leaf.value)}</span>
                      </label>
                    {/each}
                    {#if leaves.length === 0}<div class="dim pad">{t('full.full-rest-a.ros.leaves.none')}</div>{/if}
                    {#if leaves.length > 0 && filteredLeaves.length === 0}<div class="dim pad">
                        {t('full.full-rest-a.ros.leaves.noMatch')}
                      </div>{/if}
                  </div>
                </div>
                <div class="chart">
                  {#if plot.lines.length > 0}
                    <svg
                      viewBox="0 0 {W} {H}"
                      preserveAspectRatio="none"
                      role="img"
                      aria-label={t('full.full-rest-a.ros.chart.aria')}
                    >
                      {#each [0, 0.25, 0.5, 0.75, 1] as f (f)}
                        <line
                          x1={PAD_L}
                          x2={W - PAD_R}
                          y1={PAD_T + f * (H - PAD_T - PAD_B)}
                          y2={PAD_T + f * (H - PAD_T - PAD_B)}
                          stroke="#1c2a38"
                          stroke-width="1"
                        />
                      {/each}
                      <text x="4" y={PAD_T + 4} fill="#6e889e" font-size="10">{fmtNum(plot.yMax)}</text>
                      <text x="4" y={H - PAD_B} fill="#6e889e" font-size="10">{fmtNum(plot.yMin)}</text>
                      {#each plot.lines as line (line.path)}
                        {#if line.visible}
                          <polyline
                            points={line.points}
                            fill="none"
                            stroke={line.color}
                            stroke-width="1.8"
                            vector-effect="non-scaling-stroke"
                          />
                          <circle cx={line.lastX} cy={line.lastY} r="2.5" fill={line.color} />
                        {/if}
                      {/each}
                      <text x={PAD_L} y={H - 4} fill="#6e889e" font-size="10">
                        {t('full.full-rest-a.ros.chart.samples', { n: plot.sampleCount })}
                      </text>
                    </svg>
                    <div class="legend">
                      {#each plot.lines as line (line.path)}
                        <div class="legendRow">
                          <span class="swatch" style="background:{line.color}"></span>
                          <span class="mono leafPath">{line.path}</span>
                          <span class="leafVal">
                            {line.visible ? fmtNum(line.last) : t('full.full-rest-a.ros.chart.noData')}
                          </span>
                        </div>
                      {/each}
                    </div>
                  {:else}
                    <div class="empty">{t('full.full-rest-a.ros.chart.empty')}</div>
                  {/if}
                </div>
              </div>
            {/if}
          {/if}
        {:else}
          <div class="empty">{t('full.full-rest-a.ros.select.topic')}</div>
        {/if}
      </div>
    </div>
  {/if}
</div>

<style>
  .ros {
    height: 100%;
    overflow: hidden;
    padding: 8px;
    font-size: 12px;
    display: flex;
    flex-direction: column;
    gap: 6px;
    color: #cfe3f5;
  }
  .hdr {
    display: flex;
    align-items: center;
    gap: 8px;
    flex-wrap: wrap;
  }
  .grow {
    flex: 1;
    min-width: 0;
  }
  .dim {
    color: #5d7486;
    font-size: 11px;
  }
  .small {
    font-size: 10px;
  }
  .pad {
    padding: 8px;
  }
  .row {
    display: flex;
    align-items: center;
    gap: 6px;
    flex-wrap: wrap;
  }
  input {
    padding: 3px 6px;
    background: #0a1218;
    color: #cfe3f5;
    border: 1px solid #24303d;
    border-radius: 3px;
    font-size: 12px;
  }
  input.mono {
    font-family: ui-monospace, monospace;
    font-size: 11px;
  }
  input:disabled {
    opacity: 0.55;
  }
  .tb {
    padding: 3px 9px;
    background: #16222e;
    color: #cfe3f5;
    border: 1px solid #24303d;
    border-radius: 3px;
    font-size: 11px;
    cursor: pointer;
    white-space: nowrap;
  }
  .tb.on {
    background: #1d3a52;
    border-color: #2f5f86;
  }
  .tb.primary {
    background: #173a2a;
    border-color: #24503a;
    color: #b8f0cf;
  }
  .tb.danger {
    background: #3a1a1a;
    border-color: #5a2626;
    color: #ffb0b0;
  }
  .tb:disabled {
    opacity: 0.45;
    cursor: default;
  }
  .badge {
    padding: 1px 7px;
    border-radius: 8px;
    font-size: 11px;
    background: #2a2a22;
    color: #e0d49a;
    border: 1px solid #4a4326;
  }
  .badge.ok {
    background: #17351f;
    color: #9be8b4;
    border-color: #24533a;
  }
  .badge.warn {
    background: #3a2a14;
    color: #ffcf8f;
    border-color: #5a4326;
  }
  .warn {
    font-size: 11px;
    color: #ff8f8f;
    background: #2a1414;
    border: 1px solid #4a1d1d;
    border-radius: 3px;
    padding: 4px 7px;
  }
  .note {
    font-size: 11px;
    color: #6e889e;
    line-height: 1.6;
  }
  .note code {
    color: #9fc3e0;
  }
  .empty {
    flex: 1;
    min-height: 6rem;
    display: flex;
    align-items: center;
    justify-content: center;
    text-align: center;
    color: #5d7486;
    font-size: 11px;
    padding: 12px;
    border: 1px dashed #1c2a38;
    border-radius: 4px;
  }
  .main {
    flex: 1;
    min-height: 0;
    display: flex;
    gap: 8px;
  }
  .left {
    width: 36%;
    min-width: 200px;
    display: flex;
    flex-direction: column;
    gap: 5px;
    min-height: 0;
  }
  .right {
    flex: 1;
    min-width: 0;
    min-height: 0;
    display: flex;
    flex-direction: column;
    gap: 5px;
    border: 1px solid #16222d;
    border-radius: 4px;
    padding: 6px;
  }
  .list {
    flex: 1;
    min-height: 0;
    overflow: auto;
    border: 1px solid #16222d;
    border-radius: 4px;
    background: #0b131a;
  }
  .chan {
    display: flex;
    align-items: center;
    gap: 6px;
    padding: 4px 6px;
    border-bottom: 1px solid #111c25;
    cursor: pointer;
  }
  .chan:hover {
    background: #0f1c27;
  }
  .chan.sel {
    background: #14293a;
  }
  .cmeta {
    flex: 1;
    min-width: 0;
  }
  .topic {
    font-family: ui-monospace, monospace;
    font-size: 11px;
    color: #cfe3f5;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .topic.hasErr {
    color: #ff8f8f;
  }
  .count {
    color: #6e889e;
    font-size: 10px;
    min-width: 2rem;
    text-align: right;
  }
  .detailHdr {
    gap: 5px;
  }
  .metaRow {
    font-size: 11px;
  }
  .tag {
    margin-left: 6px;
    padding: 0 4px;
    font-size: 10px;
    color: #e7b06b;
    border: 1px solid #5a4a26;
    border-radius: 3px;
  }
  .warnTag {
    color: #ffcf8f;
  }
  .richPane {
    flex: 1;
    min-height: 0;
    display: flex;
    flex-direction: column;
    overflow: auto;
  }
  .raw {
    flex: 1;
    min-height: 0;
    overflow: auto;
    background: #0b131a;
    border: 1px solid #16222d;
    border-radius: 4px;
    padding: 6px 8px;
    font-family: ui-monospace, monospace;
    font-size: 11px;
  }
  .plotWrap {
    flex: 1;
    min-height: 0;
    display: flex;
    gap: 8px;
  }
  .leaves {
    width: 42%;
    min-width: 170px;
    display: flex;
    flex-direction: column;
    gap: 4px;
    min-height: 0;
  }
  .secH {
    font-size: 11px;
    color: #8fa9bf;
  }
  .leafFilter {
    width: 100%;
    box-sizing: border-box;
  }
  .leafList {
    flex: 1;
    min-height: 0;
    overflow: auto;
    background: #0b131a;
    border: 1px solid #16222d;
    border-radius: 4px;
  }
  .leafRow {
    display: flex;
    align-items: center;
    gap: 4px;
    padding: 2px 4px;
    font-size: 11px;
    cursor: pointer;
  }
  .leafPath {
    flex: 1;
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    font-family: ui-monospace, monospace;
    color: #9fc3e0;
  }
  .leafVal {
    color: #7fb8ff;
    font-size: 11px;
    font-family: ui-monospace, monospace;
  }
  .chart {
    flex: 1;
    min-width: 0;
    min-height: 0;
    display: flex;
    flex-direction: column;
    gap: 4px;
  }
  .chart svg {
    width: 100%;
    height: 200px;
    background: #0b131a;
    border: 1px solid #16222d;
    border-radius: 4px;
    font-family: ui-monospace, monospace;
  }
  .legend {
    display: flex;
    flex-direction: column;
    gap: 2px;
    overflow: auto;
    max-height: 8rem;
  }
  .legendRow {
    display: flex;
    align-items: center;
    gap: 5px;
    font-size: 11px;
  }
  .swatch {
    width: 10px;
    height: 3px;
    border-radius: 2px;
    flex: none;
  }
  .mono {
    font-family: ui-monospace, monospace;
  }
</style>
