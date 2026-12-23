<script module lang="ts">
  type Reference = { prefix: string; hz: number; coeff: number[] };
  const pinned = $state<{ file: string; model?: Reference }>({ file: '' });
</script>

<script lang="ts">
  import { logState } from '../logFeed';
  import { pidReview } from '../pidReview.svelte';
  import { outerParams } from '../pid';
  import AnalysisChart from './analysis/AnalysisChart.svelte';
  import { onDestroy } from 'svelte';
  import { runAuxAnalysis, cancelAuxAnalysis } from '../analysisFeed.svelte.ts';
  import {
    analysisWindowState,
    setAnalysisWindow,
    setAnalysisWindowEnabled,
    clearAnalysisWindow
  } from '../analysisWindow.svelte.ts';

  type TrialDetail = {
    start: number;
    count: number;
    duration: number;
    ratePeak: number;
    peakMs: number;
    anglePeak: number;
    trace: [number, number, number][];
    responsePeak?: number;
    targetPct?: number;
  };
  type Row = {
    axis: 'roll' | 'pitch' | 'yaw' | 'north' | 'east' | 'down';
    scan?: {
      count: number;
      eligible?: number;
      excluded?: boolean;
      limited: boolean;
      windows: { start: number; end: number; r2: number; candidate: number[] }[];
    };
    sampling?: (number | null)[];
    original?: { name: string; value: number | null }[];
    gain?: {
      window?: number[];
      items: { name: string; before: number | null; value: number | null }[];
      step?: number;
      reason?: string;
      improvement?: number;
      r2?: number;
      method?: 'empirical' | 'model';
      search?: { min_pct: number; max_pct: number; step_pct: number; resolved_step_pct?: number };
    };
    peak?: number;
    source?: string;
    trace?: [number, number | null, number | null][];
    samples: number;
    paired: number;
    targets: number;
    bias?: number;
    rmse?: number;
    slope?: number;
    r2?: number;
    note: string;
    sigma?: number;
    floor?: number;
    native?: {
      complete?: number;
      stopped?: number;
      P?: number;
      I?: number;
      D?: number;
      angle?: number;
      angleName?: string;
      angleOriginal?: number;
    };
    atun?: {
      time: number;
      values: (number | null)[];
      detail?: TrialDetail | null;
      stage?: string | null;
      kind?: string | null;
    }[];
    atde?: { total: number; unmatched: number; samples: number } | null;
    dynamics?: {
      bursts?: number;
      active_s?: number;
      jump?: number;
      trace?: number[][];
      model?: {
        reference?: Reference;
        cross_r2?: number;
        cross_reason?: string;
        filter?: string;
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
        arx?: {
          baseline?: { na: number; nb: number; delay: number; delay_ms: number; r2: number };
          selected?: {
            na: number;
            nb: number;
            delay: number;
            delay_ms: number;
            bic: number;
            train_r2?: number | null;
            r2?: number | null;
            coeff?: number[];
          };
          models?: {
            na: number;
            nb: number;
            delay: number;
            delay_ms: number;
            bic: number;
            train_r2?: number | null;
            r2?: number | null;
            coeff?: number[];
          }[];
          note?: string;
          folds?: {
            k: number;
            valid: number;
            baseline_median?: number | null;
            arx_median?: number | null;
            improved: number;
            fold_passed: boolean;
            cross_log_required?: boolean;
            folds: {
              fold: number;
              start_s: number;
              end_s: number;
              baseline_r2?: number | null;
              arx_r2?: number | null;
              na?: number | null;
              nb?: number | null;
              error?: string;
            }[];
          };
          optimization?: {
            reason?: string;
            na?: number;
            nb?: number;
            delay?: number;
            pid?: number[];
            ff?: number;
            k?: number;
            step?: number;
            candidate?: number[];
            base?: number;
            score?: number;
            t?: number[];
            current?: number[];
            response?: number[];
          };
        };
        simulation?: {
          reason?: string;
          pid?: number[];
          ff?: number;
          k?: number;
          step?: number;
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
  const names = { roll: '横滚', pitch: '俯仰', yaw: '偏航', north: '北 N', east: '东 E', down: '下 D' };
  const fmt = (n?: number) => (n != null && Number.isFinite(n) ? n.toFixed(3) : '—');
  const stageLabels: Record<string, string> = {
    RATE_D_UP: '速率 D ↑',
    RATE_D_DOWN: '速率 D ↓',
    RATE_P_UP: '速率 P ↑',
    RATE_FF_UP: '速率 FF ↑',
    ANGLE_P_DOWN: '姿态 P ↓',
    ANGLE_P_UP: '姿态 P ↑',
    MAX_GAINS: '最大增益',
    TUNE_CHECK: '试飞检查',
    TUNE_COMPLETE: '试调完成'
  };
  const stageText = (s?: string | null) => (s ? (stageLabels[s] ?? s) : '—');
  type StageSummary = {
    step: number;
    label: string;
    count: number;
    matched: number;
    pct?: string;
    pctRange?: string;
    peakMs?: string;
    rp: string;
    rd: string;
    sp: string;
  };
  function summarizeStages(list: NonNullable<Row['atun']>): StageSummary[] {
    type Acc = {
      step: number;
      label: string;
      count: number;
      matched: number;
      pctSum: number;
      pctN: number;
      pctMin: number;
      pctMax: number;
      peakSum: number;
      peakN: number;
      first: (number | null)[];
      last: (number | null)[];
    };
    const acc: Acc[] = [];
    for (const record of list) {
      const step = record.values[0];
      if (step == null) continue;
      let s = acc.find((x) => x.step === step);
      if (!s) {
        s = {
          step,
          label: stageText(record.stage),
          count: 0,
          matched: 0,
          pctSum: 0,
          pctN: 0,
          pctMin: Infinity,
          pctMax: -Infinity,
          peakSum: 0,
          peakN: 0,
          first: [null, null, null],
          last: [null, null, null]
        };
        acc.push(s);
      }
      s.count += 1;
      s.last = record.values.slice(4, 7);
      if (s.count === 1) s.first = record.values.slice(4, 7);
      if (!record.detail) continue;
      s.matched += 1;
      if (record.detail.targetPct != null) {
        s.pctSum += record.detail.targetPct;
        s.pctN += 1;
        s.pctMin = Math.min(s.pctMin, record.detail.targetPct);
        s.pctMax = Math.max(s.pctMax, record.detail.targetPct);
      }
      if (record.detail.peakMs != null) {
        s.peakSum += record.detail.peakMs;
        s.peakN += 1;
      }
    }
    const num = (v: number | null) => (v == null ? '—' : Number(v.toPrecision(4)).toString());
    return acc.map((s) => ({
      step: s.step,
      label: s.label,
      count: s.count,
      matched: s.matched,
      pct: s.pctN ? (s.pctSum / s.pctN).toFixed(1) + '%' : undefined,
      pctRange: s.pctN ? s.pctMin.toFixed(1) + '–' + s.pctMax.toFixed(1) + '%' : undefined,
      peakMs: s.peakN ? (s.peakSum / s.peakN).toFixed(0) : undefined,
      rp: num(s.first[0]) + ' → ' + num(s.last[0]),
      rd: num(s.first[1]) + ' → ' + num(s.last[1]),
      sp: num(s.first[2]) + ' → ' + num(s.last[2])
    }));
  }
  let rows = $state.raw<Row[]>([]);
  let selected = $state(0);
  const layers = { rate: '三轴角速度诊断', angle: '姿态环', velocity: '速度环', position: '位置环' };
  type Layer = keyof typeof layers;
  let active = $state<Layer>('rate');
  let px = $state(false);
  let notice = $state('');
  const unit = $derived({ rate: '°/s', angle: '°', velocity: 'm/s', position: 'm' }[active]);
  const rowNow = $derived(rows[selected]);
  const outerTrace = $derived(rowNow?.trace ?? []);
  const gain = $derived(rowNow?.gain);
  const keys = $derived(
    gain?.items.map((v) => v.name) ?? (rowNow && active !== 'rate' ? outerParams(active, rowNow.axis, px) : [])
  );
  const gainText = (v: number | null) => (v == null ? '未记录' : Number(v.toPrecision(6)));
  let revision = -1;
  let file = '';
  function currentLog() {
    if (
      logState.loading ||
      file !== logState.path ||
      file !== analysisWindowState.logKey ||
      revision !== logState.openedRevision ||
      measured !== windowKey
    ) {
      error = '日志或选区已变化，请重新诊断';
      rows = [];
      return false;
    }
    return true;
  }
  function sendOuter() {
    if (!currentLog()) return;
    if (!gain?.step) return;
    if (pidReview.pending) {
      notice = 'PID 面板有待核对候选，请先处理';
      return;
    }
    const items = gain.items.flatMap(({ name, before, value }) =>
      before == null || value == null ? [] : [{ name, before, value }]
    );
    if (!items.length || items.length !== gain.items.length) return;
    const axis = active !== 'angle' && selected !== 2 ? '北、东共用' : names[rowNow.axis];
    pidReview.pending = {
      source: [analysisWindowState.logKey, scope, layers[active], axis].join(' · '),
      layer: active === 'angle' ? 'angle' : 'pos',
      items
    };
    notice = '已发送到 PID 调参，请核对原值';
  }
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
  const native = $derived(rowNow?.native);
  const atun = $derived(rows[selected]?.atun ?? []);
  const stages = $derived(summarizeStages(atun));
  let trial = $state<number | null>(null);
  const picked = $derived(trial != null ? (atun[trial]?.detail ?? null) : null);
  const atde = $derived(rowNow?.atde);
  let checkedFile = $state('');
  let measured = $state('');

  function sendCandidate() {
    if (!currentLog()) return;
    if (!sim?.candidate || !sim.pid || !model?.prefix || sim.ff == null || sim.k == null) return;
    if (pidReview.pending) {
      notice = 'PID 面板有待核对候选，请先处理';
      return;
    }
    const prefix = model.prefix;
    const items = sim.pid.map((before, i) => ({ name: prefix + '_' + 'PID'[i], before, value: sim!.candidate![i] }));
    items.push({ name: prefix + '_FF', before: sim.ff, value: sim.ff });
    if (prefix.startsWith('MC_')) items.push({ name: prefix + '_K', before: sim.k, value: sim.k });
    pidReview.pending = { source: analysisWindowState.logKey + ' · ' + scope + ' · ' + names[rowNow.axis], items };
    notice = '已发送到 PID 调参，请打开面板核对原值';
  }

  function sendArxCandidate() {
    const o = model?.arx?.optimization;
    if (!currentLog()) return;
    if (!o?.candidate || !o.pid || !model?.prefix || o.ff == null || o.k == null) return;
    if (pidReview.pending) {
      notice = 'PID 面板有待核对候选，请先处理';
      return;
    }
    const prefix = model.prefix;
    const items = o.pid.map((before, i) => ({ name: prefix + '_' + 'PID'[i], before, value: o.candidate![i] }));
    items.push({ name: prefix + '_FF', before: o.ff, value: o.ff });
    if (prefix.startsWith('MC_')) items.push({ name: prefix + '_K', before: o.k, value: o.k });
    pidReview.pending = {
      source: analysisWindowState.logKey + ' · ' + scope + ' · ' + names[rowNow.axis] + ' · 多阶 ARX-OE',
      items
    };
    notice = '已发送到 PID 调参，请打开面板核对原值';
  }

  async function run(layer: Layer) {
    active = layer;
    notice = '';
    selected = 0;
    rows = [];
    trial = null;
    error = '';
    measured = windowKey;
    revision = logState.openedRevision;
    file = logState.path;
    if (!currentLog()) return;
    const useRef = pinned.model && pinned.file !== analysisWindowState.logKey;
    checkedFile = useRef ? pinned.file : '';
    const job = runAuxAnalysis('rate_tracking', {
      layer,
      scan: layer === 'rate' && !range,
      ...(range ? { time_start_s: range.startS, time_end_s: range.endS } : {}),
      ...(useRef ? { reference: pinned.model } : {})
    });
    req = job.reqId;
    try {
      const result = (await job.promise) as unknown as { rows: Row[]; layer?: string; px4?: boolean };
      if (layer !== 'rate' && result.layer !== layer) throw new Error('当前后端未支持外环诊断');
      if (!currentLog()) return;
      if (layer !== 'rate' && result.px4 !== (logState.kind === 'ulog'))
        throw new Error('固件与当前日志不匹配，请重新打开日志');
      px = !!result.px4;
      rows = result.rows;
      const hit = rows.findIndex((r) => r.scan?.windows.length);
      selected =
        hit >= 0
          ? hit
          : rows.reduce((best, row, i) => ((row.atun?.length ?? 0) > (rows[best].atun?.length ?? 0) ? i : best), 0);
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
  <div class="axes">
    {#each Object.keys(layers) as key (key)}
      <button onclick={() => run(key as Layer)} disabled={!!req} aria-pressed={active === key}>
        {req && active === key ? '分析中…' : layers[key as Layer]}
      </button>
    {/each}
    {#if notice}<span role="status">{notice}</span>{/if}
  </div>
  <span>{scope}</span>
  {#if active === 'rate' && range}<button
      disabled={!!req}
      onclick={() => {
        clearAnalysisWindow();
        void run('rate');
      }}
    >
      返回整份日志
    </button>{/if}
  {#if pinned.model && active === 'rate'}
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
              <th>轴</th><th>目标条数</th><th>配对 / 反馈</th><th>RMSE {unit}</th><th>平均偏差 {unit}</th><th>
                斜率
              </th><th> R² </th><th>数据质量</th>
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
          <button
            aria-pressed={selected === i}
            onclick={() => {
              selected = i;
              trial = null;
            }}
          >
            {names[row.axis]}{row.atun?.length ? ' · ' + row.atun.length : ''}
          </button>
        {/each}
        {#if active === 'rate'}<span>{d?.bursts ? '动态响应 · 高速脉冲' : '动态响应 · 自动选段'}</span>{/if}
      </div>
      {#if native?.complete != null || atun.length}
        <div class="native">
          <strong>
            飞控 AutoTune · {names[rowNow.axis]} · {native?.complete != null
              ? fmt(native.complete) + ' s 完成'
              : '选区内未见本轴完成消息'}
          </strong>
          {#if native?.stopped != null}
            · {fmt(native.stopped)} s 停止{/if}
          {#if native?.complete != null}
            <div class="scroll">
              <table class="gain">
                <thead><tr><th>原始参数名</th><th>日志原值</th><th>飞控完成值</th></tr></thead>
                <tbody>
                  {#if active === 'rate'}
                    {#each rowNow.original ?? [] as item, i (item.name)}
                      <tr>
                        <th>{item.name}</th><td>{gainText(item.value)}</td><td>
                          {[native.P, native.I, native.D][i] ?? '未报告'}
                        </td>
                      </tr>
                    {/each}
                  {/if}
                  <tr>
                    <th>{native.angleName ?? gain?.items[0]?.name}</th><td>
                      {gainText((active === 'rate' ? native.angleOriginal : gain?.items[0]?.before) ?? null)}
                    </td><td>{native.angle ?? '未报告'}</td>
                  </tr>
                </tbody>
              </table>
            </div>
            <div>来自飞控完成消息，数值按消息精度显示。是否保存需回读确认。</div>
          {/if}
          {#if atun.length}<div>
              试调记录 {atun.length} 条 · {fmt(atun[0].time)}–{fmt(atun[atun.length - 1].time)} s
            </div>{/if}
        </div>
      {/if}
      {#if rowNow.sigma != null}
        <div>
          目标标准差 {fmt(rowNow.sigma)}
          {unit} · 跟踪拟合门槛 ≥{rowNow.floor}
          {unit} · 配对覆盖率 {((100 * rowNow.paired) / rowNow.samples).toFixed(1)}%（需 ≥80%）
        </div>
      {/if}
      {#if active === 'rate' && rowNow.sampling}
        <div>
          采样中位频率 · {#each rowNow.sampling as hz, i (i)}{['目标', '反馈', '控制输出'][i]}
            {hz == null ? '缺失' : hz.toFixed(1) + ' Hz'}{i < 2 ? ' / ' : ''}{/each}
        </div>
        {#if rowNow.scan}
          <div>
            局部复核 · 已检查 {rowNow.scan.count} 个 12 s 窗口 · 试调区间外采样合格 {rowNow.scan.eligible ?? 0}
            个 · {rowNow.scan.windows.length} 个候选{rowNow.scan.limited ? '（仅前 24 分钟）' : ''}
          </div>
          {#if rowNow.scan.excluded}
            <div>
              选区含 AutoTune，已按 Started / Stopped 剔除试调区间；合格窗口要求目标、反馈、控制输出中位频率同时 ≥50
              Hz。
            </div>
            {#if (rowNow.scan.eligible ?? 0) === 0}
              <div>试调区间外没有采样合格的窗口，这部分需要下次补录。</div>
            {/if}
          {/if}
          {#if rowNow.scan.windows.length}
            <div>局部候选仅反映该片段，需用另一航次验证。点击查看完整比较。</div>
            {#each rowNow.scan.windows as w (w.start)}
              <button
                onclick={async () => {
                  const index = selected;
                  setAnalysisWindowEnabled(true);
                  setAnalysisWindow(w.start, w.end);
                  await run('rate');
                  if (rows[index]) selected = index;
                }}
              >
                {fmt(w.start)}–{fmt(w.end)} s · R² {fmt(w.r2)} · P/I/D {w.candidate.map(gainText).join(' / ')}
              </button>
            {/each}
          {/if}
        {/if}
        {#if !sim?.pid && rowNow.original}
          {#if native?.complete == null}
            <div class="scroll">
              <table class="gain">
                <thead><tr><th>原始参数名</th><th>日志原值</th><th>推荐值</th></tr></thead>
                <tbody>
                  {#each rowNow.original as item (item.name)}
                    <tr><th>{item.name}</th><td>{gainText(item.value)}</td><td>—</td></tr>
                  {/each}
                </tbody>
              </table>
            </div>
          {/if}
          <div>RGCS 离线模型未推荐 · {sim?.reason ?? model?.reason ?? d?.reason ?? rowNow.note}</div>
        {/if}
      {/if}
      {#if active !== 'rate'}
        <div>{rowNow.source} · 最大绝对误差 {fmt(rowNow.peak)} {unit}</div>
        <div>
          {active === 'angle'
            ? selected === 2
              ? '偏航按最短角差统计，曲线展开跨零角度'
              : '姿态角以度显示'
            : selected === 2
              ? '垂直轴向下为正'
              : '北、东轴共用水平增益'}{#if !gain}
            · {keys.join(' / ')}{/if}
        </div>
        {#if gain}
          {#if native?.complete == null}
            <div class="scroll">
              <table class="gain">
                <thead><tr><th>原始参数名</th><th>日志原值</th><th>推荐值</th><th>变化幅度</th></tr></thead>
                <tbody>
                  {#each gain.items as item, i (item.name)}
                    <tr>
                      <th>{item.name}</th><td>{gainText(item.before)}</td>
                      <td>
                        {#if i === 0 && gain.step}<strong>
                            {gainText(item.value)}
                          </strong>{:else if i > 0 && item.before != null}保持原值{:else}—{/if}
                      </td>
                      <td>
                        {i === 0 && gain.step
                          ? (gain.step > 0 ? '+' : '') + Number(gain.step.toPrecision(6)) + '%'
                          : '—'}
                      </td>
                    </tr>
                  {/each}
                </tbody>
              </table>
            </div>
          {/if}
          {#if gain.window}<div>
              增益比较选段 {fmt(gain.window[0])}–{fmt(gain.window[1])} s · 表格跟踪统计仍覆盖整个分析区间
            </div>{/if}
          {#if gain.reason}<div>RGCS 离线模型未推荐 · {gain.reason}</div>{/if}
          {#if gain.r2 != null}<div>
              留出段变化率 R² {fmt(gain.r2)}{#if gain.improvement != null}
                · 本轴预计 RMSE 降低 {(100 * gain.improvement).toFixed(1)}%{/if}
            </div>{/if}
          {#if gain.step}
            {#if gain.method === 'model'}
              <div>
                步长搜索（旧简化模型） · P −50%…+100% 先 5% 粗扫，再逐级加密到
                {gain.search?.resolved_step_pct != null
                  ? Number(gain.search.resolved_step_pct.toPrecision(2)) + '%'
                  : '—'} 的步长精度并保持同一门槛；固定其余控制量，未模拟限幅和轴间耦合。
              </div>
            {:else}
              <div>经验法 · 只比较 P ±10%，固定其余控制量，未模拟限幅和轴间耦合。</div>
            {/if}
            <button onclick={sendOuter}>发送到 PID 面板核对</button>
          {/if}
        {/if}
        <button
          onclick={() => {
            pidReview.focus = { layer: active === 'angle' ? 'angle' : 'pos', names: keys, px4: px };
            notice = '打开 PID 调参面板查看已标记参数';
          }}
        >
          在 PID 面板标记参数
        </button>
        {#if outerTrace.length}
          <AnalysisChart
            title={names[rowNow.axis] + ' · ' + layers[active]}
            xLabel="s"
            yLabel={unit}
            height={190}
            series={[
              { name: '目标', color: '#ffc354', x: outerTrace.map((v) => v[0]), y: outerTrace.map((v) => v[1]) },
              { name: '实测', color: '#58baff', x: outerTrace.map((v) => v[0]), y: outerTrace.map((v) => v[2]) }
            ]}
          />
          <AnalysisChart
            title="跟踪误差 · 实测减目标"
            xLabel="s"
            yLabel={unit}
            height={145}
            series={[
              {
                name: '误差',
                color: '#ed8880',
                x: outerTrace.map((v) => v[0]),
                y: outerTrace.map((v) => (v[1] == null || v[2] == null ? null : v[2] - v[1]))
              }
            ]}
          />
        {/if}
      {/if}
      {#if atun.length || (atde?.total ?? 0) > 0}
        <details>
          <summary>
            AutoTune · {names[rows[selected].axis]} · {atun.length} 条 ATUN 试调记录{#if atde && atde.total > 0}
              · 未匹配波形 {atde.unmatched} 段{/if}
          </summary>
          飞控记录的原始字段，试调值不代表最终保存的增益。
          {#if atde && atde.total > 0}
            <div>
              ATDE 波形 {atde.total} 段 · 已匹配 {atde.total - atde.unmatched} 段 · 没有汇总的波形
              <strong>{atde.unmatched}</strong> 段 · 原始 {atde.samples} 点 · 按时间匹配，不按序号。
            </div>
          {/if}
          {#if stages.length}
            <div>
              阶段按飞控 TuneStep 的 TuneType 枚举标注：速率 / 姿态目标使用各自通道（°/s 或 °）。Targ、Min、Max
              是该次试调的实测目标与最小/最大值；峰值 / 目标 = ATDE 该通道最大变化 / |Targ|，只描述本次试调。
            </div>
            <div class="scroll">
              <table class="gain">
                <thead>
                  <tr>
                    <th>阶段</th><th>次数</th><th>已配波形</th><th>峰值/目标 均</th><th>范围</th><th>平均达峰 ms</th>
                    <th>RP 首→末</th><th>RD 首→末</th><th>SP 首→末</th>
                  </tr>
                </thead>
                <tbody>
                  {#each stages as s (s.step)}
                    <tr>
                      <th title={s.label}>{s.label}</th>
                      <td>{s.count}</td><td>{s.matched}</td>
                      <td>{s.pct ?? '—'}</td><td>{s.pctRange ?? '—'}</td><td>{s.peakMs ?? '—'}</td>
                      <td>{s.rp}</td><td>{s.rd}</td><td>{s.sp}</td>
                    </tr>
                  {/each}
                </tbody>
              </table>
            </div>
          {/if}
          {#if atun.length}
            <div class="scroll trials">
              <table>
                <thead>
                  <tr>
                    <th>时间 s</th><th>阶段</th><th>Rate 峰值 °/s</th><th>达峰 ms</th><th>角度峰值 °</th><th>
                      峰值 / 目标
                    </th><th>点数</th><th>波形</th>
                    {#each ['TuneStep', 'Targ', 'Min', 'Max', 'RP', 'RD', 'SP'] as label (label)}<th>
                        {label}
                      </th>{/each}
                  </tr>
                </thead>
                <tbody>
                  {#each atun as record, i (i)}
                    <tr>
                      <td>{fmt(record.time)}</td>
                      <td title={record.stage ?? ''}>{stageText(record.stage)}</td>
                      <td>{record.detail ? fmt(record.detail.ratePeak) : '—'}</td>
                      <td>{record.detail ? record.detail.peakMs.toFixed(1) : '—'}</td>
                      <td>{record.detail ? fmt(record.detail.anglePeak) : '—'}</td>
                      <td>{record.detail?.targetPct != null ? record.detail.targetPct.toFixed(1) + '%' : '—'}</td>
                      <td>{record.detail ? record.detail.count : '—'}</td>
                      <td>
                        {#if record.detail}
                          <button aria-pressed={trial === i} onclick={() => (trial = trial === i ? null : i)}>
                            {trial === i ? '收起' : '查看'}
                          </button>
                        {:else}
                          未匹配
                        {/if}
                      </td>
                      {#each record.values as value, j (j)}<td>
                          {value == null ? '—' : Number(value.toPrecision(5))}
                        </td>{/each}
                    </tr>
                  {/each}
                </tbody>
              </table>
            </div>
            {#if picked}
              <div>
                第 {(trial ?? 0) + 1} 条 ATUN · ATDE {fmt(picked.start)} s 起 · 持续 {picked.duration.toFixed(1)}
                ms · 原始 {picked.count} 点（曲线抽稀至 ≤64 点，峰值取原始样本）· Rate 峰值 {fmt(picked.ratePeak)} °/s @
                {picked.peakMs.toFixed(1)} ms · 角度峰值 {fmt(picked.anglePeak)}°
              </div>
              <AnalysisChart
                title="逐次试调波形 · 角速度 Rate"
                xLabel="ms"
                yLabel="°/s"
                height={170}
                series={[
                  {
                    name: 'Rate',
                    color: '#58baff',
                    x: picked.trace.map((v) => v[0]),
                    y: picked.trace.map((v) => v[2])
                  }
                ]}
              />
              <AnalysisChart
                title="逐次试调波形 · 角度 Angle"
                xLabel="ms"
                yLabel="°"
                height={130}
                series={[
                  {
                    name: 'Angle',
                    color: '#ffc354',
                    x: picked.trace.map((v) => v[0]),
                    y: picked.trace.map((v) => v[1])
                  }
                ]}
              />
            {/if}
          {/if}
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
      {#if d?.reason && (model || !rowNow.original)}<div>{d.reason}</div>{/if}
      {#if model}
        <details open>
          <summary>动力学辨识 · {model.prefix ?? '数据不足'} · 留出验证 R² {fmt(model.r2)}</summary>
          {#if model.filter}<div>{model.filter}</div>{/if}
          {#if model.training}
            <div>
              训练 {model.training} 段 · 独立验证 {model.validation} 段 · 已过滤 {Number(d?.bursts) -
                model.training -
                (model.validation ?? 0)} 段（长度、控制输出或饱和检查）
            </div>
          {/if}
          {#if model.arx}
            <details>
              <summary>
                多阶 ARX-OE 对照 · 选 ARX({model.arx.selected?.na ?? '—'},{model.arx.selected?.nb ?? '—'}) · 留出 R² {fmt(
                  model.arx.selected?.r2 ?? undefined
                )}
              </summary>
              <div>
                基线 ARX(1,1) · 延迟 {fmt(model.arx.baseline?.delay_ms)} ms · 留出 R² {fmt(
                  model.arx.baseline?.r2
                )}；高阶从一阶解加零项起，训练段做自由递推 OE 细化，按训练段 BIC 选阶。验证 R² 只报告，不参与选阶。
              </div>
              <div class="scroll">
                <table>
                  <thead>
                    <tr>
                      <th>na</th><th>nb</th><th>延迟 ms</th><th>训练 BIC</th><th>训练 R²</th><th>留出 R²</th>
                    </tr>
                  </thead>
                  <tbody>
                    {#each model.arx.models ?? [] as m (m.na * 10 + m.nb)}
                      <tr>
                        <td>{m.na}</td><td>{m.nb}</td><td>{fmt(m.delay_ms)}</td><td>{fmt(m.bic)}</td>
                        <td>{fmt(m.train_r2 ?? undefined)}</td>
                        <td>{fmt(m.r2 ?? undefined)}</td>
                      </tr>
                    {/each}
                  </tbody>
                </table>
              </div>
              <div>{model.arx.note}</div>
              {#if model.arx.folds}
                <div>
                  <strong>多折复验 K={model.arx.folds.k}</strong> · 有效 {model.arx.folds.valid} 折 · 留出中位 R² 基线 {fmt(
                    model.arx.folds.baseline_median ?? undefined
                  )} → H1 {fmt(model.arx.folds.arx_median ?? undefined)} · 改善 {model.arx.folds.improved}/{model.arx
                    .folds.valid} 折 · {model.arx.folds.fold_passed ? '多折门槛通过（仍需跨日志）' : '多折门槛未通过'}
                </div>
                <div class="scroll">
                  <table>
                    <thead>
                      <tr><th>折</th><th>时间 s</th><th>基线 R²</th><th>H1 R²</th><th>na</th><th>nb</th></tr>
                    </thead>
                    <tbody>
                      {#each model.arx.folds.folds as f (f.fold)}
                        <tr title={f.error ?? ''}>
                          <td>{f.fold + 1}</td><td>{fmt(f.start_s)}–{fmt(f.end_s)}</td>
                          <td>{fmt(f.baseline_r2 ?? undefined)}</td><td>{fmt(f.arx_r2 ?? undefined)}</td>
                          <td>{f.na ?? '—'}</td><td>{f.nb ?? '—'}</td>
                        </tr>
                      {/each}
                    </tbody>
                  </table>
                </div>
                <div>
                  每折重新辨识一阶基线并做相同的 OE 细化；门槛为中位 R²≥0.80、相对基线提升≥0.05
                  且多数折同向，跨日志验证仍必需。
                </div>
              {:else}
                <div>多折复验仅用于单段连续窗口；短脉冲/分段选区不计算。</div>
              {/if}
              {#if model.arx.optimization}
                <div>
                  <strong>多阶 ARX-OE 模型闭环比较</strong> · ARX({model.arx.optimization.na ?? model.arx.selected?.na},
                  {model.arx.optimization.nb ?? model.arx.selected?.nb}) · 延迟采样
                  {model.arx.optimization.delay ?? model.arx.selected?.delay}
                </div>
                {#if model.arx.optimization.candidate && model.arx.optimization.pid}
                  <div>
                    仅在 P/I/D 中改一项 · 步幅 {model.arx.optimization.step}% · 预测综合代价
                    {fmt(model.arx.optimization.base)} → {fmt(model.arx.optimization.score)}
                  </div>
                  <table>
                    <thead><tr><th>参数</th><th>日志值</th><th>多阶模型候选</th></tr></thead>
                    <tbody>
                      {#each model.arx.optimization.pid as value, i (i)}
                        <tr>
                          <td>{model.prefix}_{'PID'[i]}</td><td>{Number(value.toPrecision(6))}</td>
                          <td>{Number(model.arx.optimization.candidate[i].toPrecision(6))}</td>
                        </tr>
                      {/each}
                    </tbody>
                  </table>
                  <button onclick={sendArxCandidate}>发送到 PID 面板核对</button>
                  <div>多阶 ARX-OE 模型的闭环仿真候选；四折门槛已过，但跨日志验证仍必需。</div>
                {:else}
                  <div>多阶模型闭环仿真未生成候选 · {model.arx.optimization.reason ?? '模型或增益不足'}</div>
                {/if}
              {:else if model.arx.folds?.fold_passed}
                <div>四折门槛通过，但日志增益不完整或无效，未做多阶闭环仿真。</div>
              {/if}
              <div>
                只有 folds.fold_passed 为真才用 selected 多阶模型做闭环仿真并给出 arx.optimization
                候选（跨日志验证仍是必需条件）；否则此处仅作对照，不替代一阶 PID 候选。
              </div>
            </details>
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
          {#if model.reason && !rowNow.original}<div>{model.reason}</div>{/if}
          {#if sim}
            <strong>PID 离线比较 · 单次一项 · 超调不增加</strong>
            <div>
              {model.prefix?.startsWith('MC_')
                ? 'PX4 增加 5%、10%、20%、25%、30%，经验回退 10%'
                : model.prefix === 'ATC_RAT_YAW'
                  ? '偏航采用经验步幅 ±10%'
                  : '横滚 / 俯仰 P、D 增加 50% 或回退 10%、25%，I 采用经验步幅 ±10%'}
            </div>
            {#if sim.candidate}
              <button onclick={sendCandidate}>发送到 PID 面板核对（{sim.step}%）</button>
            {/if}
            {#if sim.reason && (sim.pid || !rowNow.original)}<div>{sim.reason}</div>{/if}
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
  .native {
    margin: 6px 0;
    padding: 8px 10px;
    background: #10292c;
    border-left: 3px solid #39cea0;
    color: #c3d9e3;
  }
  .native strong {
    color: #59e0b4;
  }
  .gain {
    max-width: 640px;
    background: #101f2a;
  }
  .gain th:first-child {
    text-align: left;
  }
  .gain strong {
    color: #55e6af;
  }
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
