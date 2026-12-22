<script lang="ts">
  import { onDestroy } from 'svelte';
  import { runAuxAnalysis, cancelAuxAnalysis } from '../analysisFeed.svelte.ts';
  import { analysisWindowState } from '../analysisWindow.svelte.ts';

  type Row = {
    axis: 'roll' | 'pitch' | 'yaw';
    samples: number;
    paired: number;
    targets: number;
    bias?: number;
    rmse?: number;
    slope?: number;
    r2?: number;
    note: string;
  };
  const names = { roll: '横滚', pitch: '俯仰', yaw: '偏航' };
  const fmt = (n?: number) => (n != null && Number.isFinite(n) ? n.toFixed(3) : '—');
  let rows = $state.raw<Row[]>([]);
  let req = $state('');
  let error = $state('');
  const range = $derived(analysisWindowState.enabled ? analysisWindowState.range : null);
  const scope = $derived(range ? range.startS.toFixed(2) + '–' + range.endS.toFixed(2) + ' s' : '整份日志');
  let measured = $state('');

  async function run() {
    rows = [];
    error = '';
    measured = scope;
    const job = runAuxAnalysis('rate_tracking', range ? { time_start_s: range.startS, time_end_s: range.endS } : {});
    req = job.reqId;
    try {
      const result = (await job.promise) as unknown as { rows: Row[] };
      rows = result.rows;
    } catch (e) {
      error = e instanceof Error ? e.message : '分析失败，请检查当前日志和后端版本';
    } finally {
      req = '';
    }
  }
  onDestroy(() => {
    if (req) cancelAuxAnalysis(req);
  });
</script>

<div class="rate">
  <button onclick={run} disabled={!!req}>{req ? '分析中…' : '三轴角速度诊断'}</button>
  <span>{scope}</span>
  {#if error}<span role="alert">{error}</span>{/if}
  {#if rows.length}
    {#if measured !== scope}
      <span>分析区间已改变，请重新诊断</span>
    {:else}
      <div class="scroll">
        <table>
          <thead>
            <tr>
              <th>轴</th><th>目标条数</th><th>配对 / 反馈</th><th>RMSE °/s</th><th>平均偏差 °/s</th><th>斜率</th><th>
                R²
              </th><th>数据质量</th>
            </tr>
          </thead>
          <tbody>
            {#each rows as row (row.axis)}
              <tr>
                <th>{names[row.axis]}</th><td>{row.targets}</td><td>{row.paired} / {row.samples}</td><td>
                  {fmt(row.rmse)}
                </td><td>{fmt(row.bias)}</td><td>{fmt(row.slope)}</td><td>{fmt(row.r2)}</td><td>{row.note}</td>
              </tr>
            {/each}
          </tbody>
        </table>
      </div>
      <div>
        偏差为实测减目标。斜率和 R² 描述同一时刻的线性跟踪关系，包含滞后影响，不能直接当作 PID
        增益。建议框选同一飞行模式、参数未变的片段复查。
      </div>
    {/if}
  {/if}
</div>

<style>
  .rate {
    min-width: 0;
    color: #a6c1d4;
    line-height: 1.6;
  }
  button {
    color: #64dcbb;
    border: 1px solid #296355;
    background: #102e2d;
    border-radius: 4px;
    padding: 5px 9px;
    margin-right: 8px;
    cursor: pointer;
  }
  .scroll {
    overflow-x: auto;
    margin: 5px 0;
  }
  table {
    width: 100%;
    white-space: nowrap;
    font-variant-numeric: tabular-nums;
    border-collapse: collapse;
  }
  th,
  td {
    padding: 4px 8px;
    text-align: right;
    border-bottom: 1px solid #233d50;
  }
  th {
    color: #82d8fc;
  }
  [role='alert'] {
    color: #ffb579;
  }
</style>
