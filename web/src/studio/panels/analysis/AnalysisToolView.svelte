<script lang="ts">
  /** 分析工具主区：已上线工具渲染原生视图；三期规划项显示「尚未实现」的说明、计划内容与可先用工具。 */
  import type { Component } from 'svelte';
  import {
    ANALYSIS_BY_ID,
    ANALYSIS_PLANNED_COUNT,
    ANALYSIS_READY_COUNT,
    PHASE_LABEL,
    STATUS_LABEL,
    TIME_WINDOW_TOOLS,
    analysisLogHint,
    analysisStatus
  } from '../../analysisCatalog';
  import {
    analysisWindowState,
    clearAnalysisWindow,
    setAnalysisWindow,
    setAnalysisWindowEnabled
  } from '../../analysisWindow.svelte.ts';
  import TimeRangeBrush from './TimeRangeBrush.svelte';
  import AirspeedFitView from './AirspeedFitView.svelte';
  import AnalyticTuneView from './AnalyticTuneView.svelte';
  import FilterReviewView from './FilterReviewView.svelte';
  import FilterToolView from './FilterToolView.svelte';
  import GeofenceView from './GeofenceView.svelte';
  import HardwareReportView from './HardwareReportView.svelte';
  import KinematicView from './KinematicView.svelte';
  import LogFinderView from './LogFinderView.svelte';
  import MagfitView from './MagfitView.svelte';
  import PidReviewView from './PidReviewView.svelte';
  import Px4ReviewView from './Px4ReviewView.svelte';
  import RotationCheckView from './RotationCheckView.svelte';
  import ScurveView from './ScurveView.svelte';
  import StreamStatsView from './StreamStatsView.svelte';
  import ThrustExpoView from './ThrustExpoView.svelte';

  let {
    tool,
    logPath,
    logKind,
    onpick,
    onplot,
    onLocate
  }: {
    tool: string;
    logPath: string;
    logKind: string;
    onpick?: (tool: string) => void;
    onplot?: () => void;
    onLocate?: (timeUs: number, label: string) => void;
  } = $props();

  const def = $derived(ANALYSIS_BY_ID[tool]);
  const status = $derived(def ? analysisStatus(def.phase) : 'ready');
  const logHint = $derived(def ? analysisLogHint(def.id, logPath, logKind) : '');
  /** 只有后端接受 time_start_s/time_end_s 的工具才显示"已应用"状态。 */
  const usesWindow = $derived(TIME_WINDOW_TOOLS.has(tool));
  const VIEWS: Record<string, Component<{ logPath: string; logKind: string }>> = {
    // 一期
    magfit: MagfitView,
    filter_review: FilterReviewView,
    pid_review: PidReviewView,
    filter_tool: FilterToolView,
    hardware_report: HardwareReportView,
    log_finder: LogFinderView,
    // 二期
    stream_stats: StreamStatsView,
    rotation_check: RotationCheckView,
    scurve_tool: ScurveView,
    kinematic_tool: KinematicView,
    airspeed_fit: AirspeedFitView,
    geofence_generator: GeofenceView,
    thrust_expo: ThrustExpoView,
    analytic_tune: AnalyticTuneView
  };
  const View = $derived(VIEWS[tool]);
</script>

<div class="atv">
  {#if def}
    <div class="atv-head">
      <div class="atv-title">
        <span class="atv-name">{def.name}</span>
        <span class="atv-en">{def.english}</span>
        <span class="tag">原生</span>
        {#if status === 'ready'}
          <span class="tag ready">{STATUS_LABEL.ready}</span>
        {:else}
          <span class="tag planned">{STATUS_LABEL.planned} · {PHASE_LABEL[def.phase]}</span>
        {/if}
      </div>
      <div class="atv-sum">{def.summary}</div>
    </div>
    {#if status === 'ready'}
      <div class="atv-hintbar" class:needlog={logHint !== ''}>
        <span class="hdot"></span>
        {#if logHint}
          <span class="hmain warn">{logHint}</span>
          <span class="hsub">仍可先查看工具设置；运行前需在「文件」页打开日志。</span>
        {:else}
          <span class="hmain">原生本地计算 · 只读分析；导出、送入参数或下发都需要你显式确认，不会自动写飞控。</span>
        {/if}
      </div>
    {:else}
      <div class="atv-hintbar planned">
        <span class="hdot"></span>
        <span class="hmain">尚未实现：下面列出计划内容与可先用的已上线工具；此页面不会发起任何计算或写入。</span>
      </div>
    {/if}
    {#if status === 'ready' && def !== undefined}
      <div class="atv-window">
        <TimeRangeBrush
          full={analysisWindowState.full}
          range={analysisWindowState.range}
          onselect={(a, b) => setAnalysisWindow(a, b)}
          onclear={clearAnalysisWindow}
        />
        <div class="atv-window-row">
          <label class="apply" title="关闭后区间仍保留显示，但不会传给分析作业">
            <input
              type="checkbox"
              checked={analysisWindowState.enabled}
              onchange={(e) => setAnalysisWindowEnabled(e.currentTarget.checked)}
            />
            应用时间区间
          </label>
          <button class="clear" disabled={analysisWindowState.range === null} onclick={clearAnalysisWindow}>
            清除
          </button>
          {#if analysisWindowState.full === null && onplot}
            <button class="clear" onclick={onplot}>去曲线页框选</button>
          {/if}
          <span
            class="scope"
            class:on={usesWindow && analysisWindowState.range !== null && analysisWindowState.enabled}
          >
            {#if !usesWindow}
              本工具不使用时间窗（输入说明见下方）
            {:else if analysisWindowState.enabled && analysisWindowState.range !== null}
              本工具下次运行将使用此区间 · 表单里显式填写的时间优先
            {:else}
              本工具支持时间窗 · 当前未应用
            {/if}
          </span>
        </div>
        <div class="atv-usage"><span class="u-label">使用提示</span><span>{def.hint}</span></div>
      </div>
    {/if}
    {#if tool === 'px4_review'}
      <Px4ReviewView {logPath} {logKind} {onLocate} />
    {:else if View}
      <View {logPath} {logKind} />
    {:else}
      <div class="atv-soon">
        <div class="soon-inner">
          <div class="soon-pill">规划中 · {PHASE_LABEL[def.phase]}</div>
          <div class="soon-title">「{def.name}」尚未实现</div>
          <div class="soon-sum">{def.summary}</div>
          <div class="soon-usage"><b>使用提示</b>{def.hint}</div>
          {#if def.planned_features?.length}
            <div class="soon-card">
              <div class="soon-ph">计划包含</div>
              <ul>
                {#each def.planned_features as f (f)}<li>{f}</li>{/each}
              </ul>
            </div>
          {/if}
          {#if def.planned_note}<div class="soon-note">{def.planned_note}</div>{/if}
          {#if def.alternatives?.length}
            <div class="soon-card">
              <div class="soon-ph">可以先用这些已上线工具</div>
              <div class="soon-alts">
                {#each def.alternatives as id (id)}
                  {@const alt = ANALYSIS_BY_ID[id]}
                  {#if alt}
                    <button type="button" class="altbtn" onclick={() => onpick?.(id)} title={alt.summary}>
                      <span class="altn">{alt.name}</span><span class="alte">{alt.english}</span>
                    </button>
                  {/if}
                {/each}
              </div>
            </div>
          {/if}
          <p class="soon-foot">
            RGCS 原生分析已上线 <b>{ANALYSIS_READY_COUNT}</b> 个工具（一期 6 个 + 二期 8 个），另有
            <b>{ANALYSIS_PLANNED_COUNT}</b>
            个三期规划项尚未实现。目录里保留规划项是为了说明能力边界，不影响已上线工具使用；计划与口径见
            <code>docs/NATIVE-ANALYSIS.md</code>。
          </p>
        </div>
      </div>
    {/if}
  {:else}
    <div class="atv-soon">
      <div class="soon-inner">
        <div class="soon-title">未知工具：{tool}</div>
        <p class="soon-foot">请从左侧列表选择一个已上线工具。</p>
      </div>
    </div>
  {/if}
</div>

<style>
  .atv {
    flex: 1 1 auto;
    min-height: 0;
    display: flex;
    flex-direction: column;
    overflow: hidden;
    background: #080d13;
  }
  .atv-head {
    flex: 0 0 auto;
    padding: 6px 9px 5px;
    border-bottom: 1px solid #101a24;
  }
  .atv-title {
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    gap: 5px;
  }
  .atv-name {
    color: #e6eef7;
    font-size: 13px;
    font-weight: 600;
  }
  .atv-en {
    color: #5d7486;
    font-size: 10px;
  }
  .tag {
    font-size: 9px;
    color: #6fa8d8;
    background: #0e1d2b;
    border: 1px solid #1e3a52;
    border-radius: 3px;
    padding: 0 4px;
    line-height: 1.6;
    white-space: nowrap;
  }
  .tag.ready {
    color: #4fd68b;
    background: #0a1d14;
    border-color: #1b4a31;
  }
  .tag.planned {
    color: #e3b96e;
    background: #1a1307;
    border-color: #5c451b;
  }
  .atv-sum {
    color: #8ea4b5;
    font-size: 11px;
    line-height: 1.55;
    margin-top: 3px;
  }
  .atv-hintbar {
    flex: 0 0 auto;
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    gap: 3px 7px;
    padding: 4px 10px;
    font-size: 10.5px;
    line-height: 1.55;
    color: #86a0b4;
    background: #0a1219;
    border-bottom: 1px solid #101a24;
  }
  .atv-hintbar.needlog {
    color: #ffcf77;
    background: #1a1307;
    border-bottom-color: #38290f;
  }
  .atv-hintbar.planned {
    color: #e3c98e;
    background: #141006;
    border-bottom-color: #33280f;
  }
  .hdot {
    flex: 0 0 auto;
    width: 5px;
    height: 5px;
    border-radius: 50%;
    background: #35d07f;
  }
  .needlog .hdot {
    background: #ffb020;
  }
  .atv-hintbar.planned .hdot {
    background: #9c8253;
  }
  .hmain {
    min-width: 0;
  }
  .hmain.warn {
    color: #ffcf77;
    font-weight: 600;
  }
  .hsub {
    color: #8a7b5c;
  }
  /* ---- 时间框选 + 每个工具的具体提示 ---- */
  .atv-window {
    flex: 0 0 auto;
    background: #080d13;
  }
  .atv-window-row {
    display: flex;
    align-items: center;
    gap: 7px;
    flex-wrap: wrap;
    padding: 3px 10px 4px;
    font-size: 10.5px;
    color: #5d7486;
  }
  .apply {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    cursor: pointer;
  }
  .apply input {
    width: 12px;
    height: 12px;
    margin: 0;
    accent-color: #35d07f;
  }
  .clear {
    font: inherit;
    font-size: 10.5px;
    color: #8ea4b5;
    background: #0a1219;
    border: 1px solid #1b2a36;
    border-radius: 3px;
    padding: 1px 7px;
    cursor: pointer;
  }
  .clear:disabled {
    opacity: 0.4;
    cursor: default;
  }
  .scope {
    color: #5d7486;
  }
  .scope.on {
    color: #4fd68b;
  }
  .atv-usage {
    display: flex;
    gap: 6px;
    padding: 4px 10px 6px;
    border-top: 1px solid #101a24;
    font-size: 10.5px;
    line-height: 1.6;
    color: #8ea4b5;
  }
  .u-label {
    flex: 0 0 auto;
    color: #6fa8d8;
  }
  .soon-usage {
    width: 100%;
    text-align: left;
    color: #a9bbc9;
    background: #0a1219;
    border: 1px solid #14222d;
    border-radius: 6px;
    padding: 7px 11px;
    font-size: 11.5px;
    line-height: 1.7;
  }
  .soon-usage b {
    color: #6fa8d8;
    margin-right: 7px;
  }
  .atv-soon {
    flex: 1 1 auto;
    min-height: 0;
    overflow: auto;
    display: flex;
    justify-content: center;
    align-items: flex-start;
    padding: 22px 20px 28px;
  }
  .soon-inner {
    display: flex;
    flex-direction: column;
    align-items: center;
    gap: 8px;
    width: 100%;
    max-width: 640px;
    color: #8ea4b5;
    text-align: center;
  }
  .soon-pill {
    font-size: 10px;
    color: #e3b96e;
    background: #1a1307;
    border: 1px solid #5c451b;
    border-radius: 10px;
    padding: 1px 9px;
  }
  .soon-title {
    color: #ffb020;
    font-size: 15px;
    font-weight: 600;
  }
  .soon-sum {
    color: #b8c7d6;
    font-size: 12px;
    line-height: 1.65;
    max-width: 560px;
  }
  .soon-card {
    width: 100%;
    text-align: left;
    background: #0a1219;
    border: 1px solid #14222d;
    border-radius: 6px;
    padding: 8px 12px 9px;
  }
  .soon-ph {
    color: #5d7486;
    font-size: 10px;
    letter-spacing: 0.05em;
    margin-bottom: 4px;
  }
  .soon-card ul {
    margin: 0;
    padding-left: 17px;
    color: #b8c7d6;
    font-size: 11.5px;
    line-height: 1.8;
  }
  .soon-card li::marker {
    color: #4aa3ff;
  }
  .soon-note {
    width: 100%;
    text-align: left;
    color: #e3c98e;
    background: #1a1307;
    border: 1px solid #38290f;
    border-radius: 4px;
    padding: 5px 9px;
    font-size: 11px;
    line-height: 1.65;
  }
  .soon-alts {
    display: flex;
    flex-wrap: wrap;
    gap: 5px;
    margin-top: 2px;
  }
  .altbtn {
    display: inline-flex;
    align-items: baseline;
    gap: 5px;
    font: inherit;
    font-size: 11.5px;
    color: #b8d7f2;
    background: #0c1b28;
    border: 1px solid #1f4463;
    border-radius: 4px;
    padding: 3px 9px;
    cursor: pointer;
  }
  .altbtn:hover {
    color: #ffffff;
    border-color: #4aa3ff;
    background: #10283c;
  }
  .altn {
    font-weight: 600;
  }
  .alte {
    color: #5d7486;
    font-size: 9.5px;
  }
  .soon-foot {
    margin: 4px 0 0;
    color: #8ea4b5;
    font-size: 11px;
    line-height: 1.75;
    max-width: 580px;
  }
  .soon-foot b {
    color: #c9d5e1;
  }
  .atv-soon code {
    color: #9fd0ff;
    background: #0a1219;
    border: 1px solid #1b2a36;
    border-radius: 3px;
    padding: 0 4px;
  }
</style>
