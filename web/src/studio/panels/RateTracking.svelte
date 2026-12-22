<script module lang="ts">
  type Reference = { prefix: string; hz: number; coeff: number[] };
  const pinned = $state<{ file: string; model?: Reference }>({ file: '' });
</script>

<script lang="ts">
  import AnalysisChart from './analysis/AnalysisChart.svelte';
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
    atun?: { time: number; values: (number | null)[] }[];
    dynamics?: {
      bursts?: number;
      active_s?: number;
      jump?: number;
      trace?: number[][];
      model?: {
        reference?: Reference;
        cross_r2?: number;
        cross_reason?: string;
        training?: number;
        validation?: number;
        reason?: string;
        prefix?: string;
        gain?: number;
        tau_ms?: number;
        delay_ms?: number;
        r2?: number;
        t?: number[];
        actual?: number[];
        predicted?: number[];
        simulation?: {
          reason?: string;
          pid?: number[];
          candidate?: number[];
          base?: number;
          score?: number;
          t?: number[];
          current?: number[];
          response?: number[];
        };
      };
      start?: number;
      end?: number;
      hz?: number;
      reason?: string;
      lag_ms?: number;
      correlation?: number;
      step?: { time: number; rise_ms: number; overshoot: number };
      bins?: [number, number | null, number, number][];
      segments?: number;
      phase_margin?: number;
      gain_margin?: number;
      cross?: number;
    };
  };
  const names = { roll: '横滚', pitch: '俯仰', yaw: '偏航' };
  const fmt = (n?: number) => (n != null && Number.isFinite(n) ? n.toFixed(3) : '—');
  let rows = $state.raw<Row[]>([]);
  let selected = $state(0);
  const d = $derived(rows[selected]?.dynamics);
  const model = $derived(d?.model);
  const sim = $derived(model?.simulation);
  const bins = $derived(d?.bins ?? []);
  const frequency = $derived(bins.map((b) => b[0]));
  const plots = [
    { label: '闭环幅值', unit: 'dB', color: '#62dbb6' },
    { label: '闭环相位', unit: '°', color: '#78baff' },
    { label: '相干性', unit: '0–1', color: '#ffbf65' }
  ];
  let req = $state('');
  let error = $state('');
  const range = $derived(analysisWindowState.enabled ? analysisWindowState.range : null);
  const scope = $derived(range ? range.startS.toFixed(2) + '–' + range.endS.toFixed(2) + ' s' : '整份日志');
  const windowKey = $derived(JSON.stringify(range));
  const trace = $derived(d?.trace ?? []);
  const atun = $derived(rows[selected]?.atun ?? []);
  let checkedFile = $state('');
  let measured = $state('');

  async function run() {
    selected = 0;
    rows = [];
    error = '';
    measured = windowKey;
    const useRef = pinned.model && pinned.file !== analysisWindowState.logKey;
    checkedFile = useRef ? pinned.file : '';
    const job = runAuxAnalysis('rate_tracking', {
      ...(range ? { time_start_s: range.startS, time_end_s: range.endS } : {}),
      ...(useRef ? { reference: pinned.model } : {})
    });
    req = job.reqId;
    try {
      const result = (await job.promise) as unknown as { rows: Row[] };
      rows = result.rows;
      selected = rows.reduce(
        (best, row, i) => ((row.atun?.length ?? 0) > (rows[best].atun?.length ?? 0) ? i : best),
        0
      );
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
  {#if pinned.model}
    <div>
      参考模型 · {pinned.model.prefix} · {pinned.file}
      <button
        onclick={() => {
          pinned.model = undefined;
          pinned.file = '';
        }}
      >
        清除参考
      </button>
      {pinned.file === analysisWindowState.logKey
        ? '打开同一架飞机的另一份日志后重新诊断'
        : '诊断时复核同轴模型，请确认机体和配置一致'}
    </div>
  {/if}
  {#if error}<span role="alert">{error}</span>{/if}
  {#if rows.length}
    {#if measured !== windowKey}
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
      <div class="axes">
        {#each rows as row, i (row.axis)}
          <button aria-pressed={selected === i} onclick={() => (selected = i)}>
            {names[row.axis]}{row.atun?.length ? ' · ' + row.atun.length : ''}
          </button>
        {/each}
        <span>{d?.bursts ? '动态响应 · 高速脉冲' : '动态响应 · 自动选段'}</span>
      </div>
      {#if atun.length}
        <details>
          <summary>AutoTune · {names[rows[selected].axis]} · {atun.length} 条 ATUN 试调记录</summary>
          飞控记录的原始字段，试调值不代表最终保存的增益。
          <div class="scroll trials">
            <table>
              <thead>
                <tr>
                  <th>时间 s</th>{#each ['TuneStep', 'Targ', 'Min', 'Max', 'RP', 'RD', 'SP'] as label (label)}<th>
                      {label}
                    </th>{/each}
                </tr>
              </thead>
              <tbody>
                {#each atun as trial, i (i)}<tr>
                    <td>{fmt(trial.time)}</td>
                    {#each trial.values as value, j (j)}<td>
                        {value == null ? '—' : Number(value.toPrecision(5))}
                      </td>{/each}
                  </tr>{/each}
              </tbody>
            </table>
          </div>
        </details>
      {/if}
      {#if d?.bursts}
        <div>{d.bursts} 段高速脉冲 · 累计 {fmt(d.active_s)} s · {fmt(d.hz)} Hz · 最大指令跳变 {fmt(d.jump)} °/s</div>
        <AnalysisChart
          title="起始目标绝对值最大的脉冲"
          xLabel="s"
          yLabel="°/s"
          height={175}
          series={[
            { name: '目标', color: '#ffc354', x: trace.map((v) => v[0]), y: trace.map((v) => v[1]) },
            { name: '实测', color: '#58baff', x: trace.map((v) => v[0]), y: trace.map((v) => v[2]) }
          ]}
        />
      {/if}
      {#if d?.start != null}
        <div>
          {fmt(d.start)}–{fmt(d.end)} s · {fmt(d.hz)} Hz · 采样间隔 {fmt(1000 / (d.hz ?? 1))} ms
          {#if d.lag_ms != null}
            · 相关峰滞后约 {Number(d.lag_ms.toFixed(2))} ms · 相关系数 {fmt(d.correlation)}
          {:else}
            · 未找到可靠相关峰
          {/if}
          <div>滞后按整采样点估计，包含闭环动态和记录时差，不能视为纯链路延迟。</div>
        </div>
        {#if d.step}
          <div>
            阶跃 {fmt(d.step.time)} s · 10–90% 上升 {fmt(d.step.rise_ms)} ms · 相对指令超调 {fmt(d.step.overshoot)}%
          </div>
        {:else}
          <div>未找到具有稳定前后平台的有效阶跃</div>
        {/if}
      {/if}
      {#if d?.reason}<div>{d.reason}</div>{/if}
      {#if model}
        <details open>
          <summary>动力学辨识 · {model.prefix ?? '数据不足'} · 留出验证 R² {fmt(model.r2)}</summary>
          {#if model.training}
            <div>
              训练 {model.training} 段 · 独立验证 {model.validation} 段 · 已过滤 {Number(d?.bursts) -
                model.training -
                (model.validation ?? 0)} 段（长度、控制输出或饱和检查）
            </div>
          {/if}
          {#if model.reference}
            <button
              onclick={() => {
                pinned.model = model?.reference;
                pinned.file = analysisWindowState.logKey;
              }}
            >
              固定模型以跨日志复核
            </button>
          {/if}
          {#if model.cross_r2 != null || model.cross_reason}
            <div>参考日志 {checkedFile} · {model.cross_reason ?? '固定模型验证 R² ' + fmt(model.cross_r2)}</div>
          {/if}
          {#if model.t && model.actual && model.predicted}
            <div>
              一阶增益 {fmt(model.gain)} rad/s · 时间常数 {fmt(model.tau_ms)} ms · 输入延迟 {fmt(model.delay_ms)} ms
            </div>
            <AnalysisChart
              title={model.training ? '首个验证脉冲 · R² 汇总全部验证段' : '末 30% 连续预测 · 前 70% 用于拟合'}
              xLabel="s"
              yLabel="°/s"
              height={185}
              series={[
                { name: '实测', color: '#58baff', x: model.t, y: model.actual },
                { name: '预测', color: '#ffc354', x: model.t, y: model.predicted }
              ]}
            />
          {/if}
          {#if model.reason}<div>{model.reason}</div>{/if}
          {#if sim}
            <strong>PID 离线比较 · 各项 ±5% · 超调不增加</strong>
            {#if sim.reason}<div>{sim.reason}</div>{/if}
            {#if sim.pid && sim.t && sim.current}
              <table>
                <thead><tr><th>参数</th><th>日志值</th><th>模拟候选</th></tr></thead>
                <tbody>
                  {#each sim.pid as value, i (i)}
                    <tr>
                      <td>{model.prefix}_{'PID'[i]}</td><td>{Number(value.toPrecision(6))}</td>
                      <td>{sim.candidate ? Number(sim.candidate[i].toPrecision(6)) : '—'}</td>
                    </tr>
                  {/each}
                </tbody>
              </table>
              {#if sim.score != null && sim.base}
                <div>
                  综合代价 {fmt(sim.base)} → {fmt(sim.score)} · 降低 {((1 - sim.score / sim.base) * 100).toFixed(
                    1
                  )}%（跟踪误差、控制量和超调）
                </div>
              {/if}
              <AnalysisChart
                title="10 °/s 阶跃预测"
                xLabel="s"
                yLabel="°/s"
                height={185}
                series={[
                  { name: '日志参数', color: '#58baff', x: sim.t, y: sim.current },
                  ...(sim.response ? [{ name: '模拟候选', color: '#41e19d', x: sim.t, y: sim.response }] : [])
                ]}
              />
            {/if}
            <div>简化单轴仿真，未复现固件滤波、限幅和轴间耦合。仅供离线复核，不写入飞控。</div>
          {/if}
        </details>
      {/if}
      {#if bins.length}
        <div>Welch 平均 {d?.segments} 段 · 仅显示有目标能量的频点，幅相隐藏相干性低于 0.6 的点</div>
        <div class="plots">
          {#each plots as plot, i (plot.label)}
            <AnalysisChart
              title={plot.label}
              xLabel="Hz"
              yLabel={plot.unit}
              height={175}
              xLog
              series={[
                {
                  name: plot.label,
                  color: plot.color,
                  x: frequency,
                  y: bins.map((b) => (i < 2 && b[3] < 0.6 ? null : b[i + 1]))
                }
              ]}
            />
          {/each}
        </div>
        <details>
          <summary>等效开环裕度估计 · {d?.phase_margin == null ? '无可信穿越点' : '需确认反馈结构'}</summary>
          仅在单位负反馈、无独立前馈路径的假设下适用。前馈、限幅和耦合均会影响反推结果，不作为稳定性结论。
          <div>穿越频率 {fmt(d?.cross)} Hz · 相位裕度 {fmt(d?.phase_margin)}° · 增益裕度 {fmt(d?.gain_margin)} dB</div>
        </details>
      {/if}
      <div>
        偏差为实测减目标。斜率和 R² 描述同一时刻的线性跟踪关系，包含滞后影响，不能直接当作 PID
        增益。建议框选同一飞行模式、参数未变的片段复查。
      </div>
    {/if}
  {/if}
</div>

<style>
  .axes {
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    gap: 5px;
    margin: 8px 0;
  }
  button[aria-pressed='true'] {
    background: #52dcb1;
    color: #06231e;
  }
  .plots {
    display: grid;
    grid-template-columns: repeat(auto-fit, minmax(min(100%, 260px), 1fr));
    gap: 6px;
    min-width: 0;
  }
  details {
    color: #ebc282;
    margin: 6px 0;
  }
  summary {
    cursor: pointer;
  }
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
  .trials {
    max-height: 200px;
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
