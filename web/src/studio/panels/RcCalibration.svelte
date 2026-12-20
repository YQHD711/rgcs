<script lang="ts">
  import { onDestroy } from 'svelte';
  import { getWriteBuffer, hasSeen } from '../../state/telemetry';
  import { F_ARMED, readAutopilot } from '../../lib/vehicleMode';
  import { currentVehicleInfo } from '../../lib/vehicleInfo';
  import { commandState } from '../commandFeed';
  import {
    getParamValue,
    getParamMeta,
    parameterSession,
    submitWrite,
    isWriteBusy,
    onWriteSettled,
    writeStateOf
  } from '../paramsFeed';
  import {
    rcAxes,
    identifyAxis,
    calibrationValues,
    type AxisSample,
    type Sample,
    type RcChannel
  } from '../rcCalibration';

  let {
    chans,
    px4,
    now,
    lastSeenMs,
    axes,
    locked = $bindable(false)
  }: {
    chans: RcChannel[];
    px4: boolean;
    now: number;
    lastSeenMs: number;
    axes: { chan: number; text: string }[];
    locked?: boolean;
  } = $props();

  const suffixes = $derived(['MIN', 'TRIM', 'MAX', ...(px4 ? ['REV'] : ['DZ', 'REVERSED'])]);
  const rows = $derived.by(() => {
    if (!now) return [];
    return Array.from({ length: 18 }, (_, i) => {
      const ch = i + 1;
      const live = chans.find((c) => c.index === ch);
      const fields = suffixes.map((suffix) => {
        const name = 'RC' + ch + '_' + suffix;
        return { name, suffix, value: getParamValue(name) };
      });
      return { ch, live, fields, axis: axes.find((a) => a.chan === ch)?.text };
    }).filter((r) => r.live || r.fields.some((f) => f.value !== null));
  });
  let step = $state(-1);
  let confirmed = $state(false);
  let message = $state('');
  let center: Sample = {};
  let samples = $state<AxisSample[]>([]);
  let stable = $state<Sample | null>(null);
  let windowSamples: Sample[] = [];
  let consumed = 0;
  let lastFrame = 0;
  let session = parameterSession;
  let firmware = readAutopilot();
  let changes = $state<{ name: string; before: number; value: number }[]>([]);
  let sent = $state(0);
  let writing = $state(false);
  const active = $derived(step >= 0);
  const index = $derived(Math.floor((step - 1) / 2));
  const axis = $derived(rcAxes[index]);
  const prompt = $derived(
    step === 0
      ? '四轴回中，油门也放在中间'
      : step === 9
        ? '油门最低，其余三轴回中，保持不动'
        : axis
          ? axis[1] + ' · ' + axis[step % 2 ? 2 : 3] + ' 到底，其他轴保持中位'
          : '核对校准结果'
  );
  const eligible = $derived.by(() => {
    if (!now || !commandState.available || !hasSeen(F_ARMED) || getWriteBuffer()[F_ARMED] !== 0)
      return '需要在线且未解锁的飞控';
    if (!lastSeenMs || now - lastSeenMs > 1500 || chans.length < 4) return '等待至少 4 路有效遥控信号';
    if (readAutopilot() !== (px4 ? 12 : 3)) return '等待确认固件';
    return '';
  });

  function safe(): boolean {
    return (
      session === parameterSession &&
      firmware === readAutopilot() &&
      commandState.available &&
      hasSeen(F_ARMED) &&
      getWriteBuffer()[F_ARMED] === 0 &&
      performance.now() - lastSeenMs < 1500 &&
      !document.hidden &&
      chans.length >= 4
    );
  }

  function reset(text = ''): void {
    locked = writing = confirmed = false;
    manual = false;
    draft = {};
    step = -1;
    changes = [];
    samples = [];
    stable = null;
    windowSamples = [];
    sent = 0;
    message = text;
  }

  function atRest(frame: Sample): boolean {
    return (
      samples.length === 4 &&
      samples.every((a, i) => Math.abs(frame[a.channel] - (i === 2 ? a.negative : a.trim)) <= 60)
    );
  }

  $effect(() => {
    if (manual && (session !== parameterSession || firmware !== readAutopilot())) {
      reset('连接已切换，请重新编辑');
      return;
    }
    if (!active || (manual && !writing)) {
      if (eligible || session !== parameterSession) confirmed = false;
      session = parameterSession;
      firmware = readAutopilot();
      return;
    }
    if (!safe() || eligible || now - lastSeenMs > 1500) {
      reset('信号、连接或锁定状态变化，已取消剩余操作，请核对飞控参数。');
      return;
    }
    if (lastFrame === lastSeenMs) return;
    lastFrame = lastSeenMs;
    const frame = Object.fromEntries(chans.map((c) => [c.index, c.raw]));
    if (writing && samples.length && !atRest(frame)) {
      reset('摇杆已移动，停止后续写入，请核对已写入项。');
      return;
    }
    windowSamples.push(frame);
    if (windowSamples.length > 3) windowSamples.shift();
    stable =
      windowSamples.length === 3 &&
      windowSamples.every(
        (f) => Object.keys(f).length === chans.length && chans.every((c) => Math.abs(f[c.index] - c.raw) <= 18)
      )
        ? frame
        : null;
  });

  function begin(): void {
    if (eligible || !confirmed || !safe()) return;
    if (!px4 && ![2, 3, 13, 14, 15, 29, 35].includes(currentVehicleInfo()?.vehicle_type ?? 0)) {
      message = 'ArduPilot 自动识别适用于已识别的多旋翼机型';
      return;
    }
    session = parameterSession;
    firmware = readAutopilot();
    locked = true;
    step = 0;
    message = '';
  }

  function preview(values: Record<string, number>): void {
    const list = [];
    for (const [name, value] of Object.entries(values)) {
      const before = getParamValue(name);
      const range = getParamMeta(name)?.range;
      if (before === null || !Number.isInteger(value) || (range && (value < range[0] || value > range[1]))) {
        throw Error(name + ' 未读取或超出参数范围');
      }
      if (before !== value) list.push({ name, before, value });
    }
    changes = list;
    locked = true;
    step = 10;
  }

  function capture(): void {
    if (!stable || !safe() || lastSeenMs === consumed) return;
    message = '';
    try {
      if (step === 0) {
        center = stable;
      } else if (step === 9) {
        if (!atRest(stable)) throw Error('请把油门拉低，其余三轴回中');
        preview(calibrationValues(samples, px4));
        return;
      } else {
        if (Object.keys(center).some((k) => stable![Number(k)] === undefined)) throw Error('通道缺失，请重新开始');
        const ch = identifyAxis(
          center,
          stable,
          samples.slice(0, index).map((a) => a.channel)
        );
        const value = stable[ch];
        if (value < 800 || value > 2200) throw Error('端点超出 800–2200 μs');
        if (step % 2) {
          samples.push({ channel: ch, positive: value, negative: 0, trim: center[ch] });
        } else {
          const a = samples[index]!;
          if (ch !== a.channel || (value - a.trim) * (a.positive - a.trim) >= 0) throw Error('请移动同一通道到另一端');
          a.negative = value;
        }
      }
      consumed = lastSeenMs;
      windowSamples = [];
      stable = null;
      step++;
    } catch (e) {
      message = (e as Error).message;
    }
  }

  let manual = $state(false);
  let draft = $state<Record<string, string>>({});
  let original: Record<string, number> = {};

  function editChannels(): void {
    original = {};
    for (const row of rows) {
      for (const f of row.fields) if (f.value !== null) original[f.name] = f.value;
    }
    session = parameterSession;
    firmware = readAutopilot();
    confirmed = false;
    message = '';
    manual = locked = true;
  }

  function review(): void {
    message = '';
    try {
      const values: Record<string, number> = {};
      for (const [name, text] of Object.entries(draft)) {
        const value = Number(text);
        if (!text.trim() || !Number.isInteger(value)) throw Error(name + ' 请输入整数');
        if (value === original[name]) continue;
        const [prefix, suffix] = name.split('_');
        const read = (key: string) => {
          const id = prefix + '_' + key;
          if (getParamValue(id) !== original[id]) throw Error(id + ' 已变化，请取消后重新编辑');
          return Number(draft[id] ?? original[id]);
        };
        const lo = read('MIN'),
          mid = read('TRIM'),
          hi = read('MAX');
        read(suffix!);
        if (!(800 <= lo && lo < mid && mid < hi && hi <= 2200))
          throw Error(prefix + ' 需满足 800 ≤ MIN < TRIM < MAX ≤ 2200');
        if (suffix === 'DZ' && (value < 0 || value > 200)) throw Error(name + ' 范围为 0–200');
        if (suffix === 'REVERSED' && value === 1 && getParamValue('RCMAP_THROTTLE') === Number(prefix!.slice(2)))
          throw Error(name + ' 油门通道禁止反向');
        values[name] = value;
      }
      if (!Object.keys(values).length) throw Error('尚未修改参数');
      preview(values);
    } catch (e) {
      message = (e as Error).message;
    }
  }

  function pump(): void {
    const item = changes[sent];
    if (!item) return reset('已逐项回读核对 ' + sent + ' 项，请保持拆桨并验证各轴方向。');
    if (
      !confirmed ||
      !safe() ||
      (samples.length && (!stable || !atRest(stable))) ||
      isWriteBusy() ||
      getParamValue(item.name) !== item.before ||
      !submitWrite(item.name, item.value)
    ) {
      reset(item.name + ' 提交条件已变化，已停止。请核对已写入项。');
    }
  }
  const unsubscribe = onWriteSettled((name, ok, error) => {
    const item = changes[sent];
    if (!writing || !item || name !== item.name) return;
    if (!ok || writeStateOf(name)?.value !== item.value) {
      reset(name + ' ' + (error || '回读不一致') + '，后续未发送。');
      return;
    }
    sent++;
    pump();
  });
  onDestroy(() => {
    unsubscribe();
    locked = false;
  });
</script>

<section>
  <div class="head">
    {#if manual && !active}
      <button onclick={review}>预览修改</button>
      <button onclick={() => reset()}>取消</button>
      <span>编辑中 · 修改仅暂存，预览后确认写入</span>
    {:else if !active}
      <button disabled={!rows.some((r) => r.fields.some((f) => f.value !== null))} onclick={editChannels}>
        手动编辑
      </button>
      <label><input type="checkbox" bind:checked={confirmed} disabled={!!eligible} /> 已拆桨，飞控保持锁定</label>
      <button disabled={!!eligible || !confirmed} onclick={begin}>开始校准</button>
      {#if eligible}<span>{eligible}</span>{/if}
    {:else}
      <b>{step < 10 ? step + 1 + ' / 10' : '预览'} · {manual ? '手动修改' : prompt}</b>
      {#if step < 10}
        <button disabled={!stable} onclick={capture}>{stable ? '采集并继续' : '等待稳定'}</button>
      {:else if writing}
        <span>已核对 {sent} / {changes.length}</span>
      {:else if changes.length}
        {#if manual}
          <button
            onclick={() => {
              step = -1;
              changes = [];
              confirmed = false;
            }}
          >
            返回编辑
          </button>
          <label><input type="checkbox" bind:checked={confirmed} disabled={!!eligible} /> 已拆桨，飞控保持锁定</label>
          {#if eligible}<span>{eligible}</span>{/if}
        {/if}
        <button
          disabled={!confirmed || !!eligible || (!!samples.length && (!stable || !atRest(stable)))}
          onclick={() => {
            if (window.confirm('确认写入 ' + changes.length + ' 项？请保持锁定。中断后已写入项不会自动回滚。')) {
              writing = true;
              pump();
            }
          }}
        >
          确认写入 {changes.length} 项
        </button>
      {:else}
        <span>与飞控当前参数一致，无需写入</span>
      {/if}
      <button onclick={() => reset(writing ? '已停止后续写入，在途项请重新核对。' : '')}>
        {writing ? '停止后续写入' : manual ? '取消' : '退出校准'}
      </button>
    {/if}
  </div>
  {#if active && step < 10}
    <div class="guide" aria-label="目标摇杆位置">
      {#each rcAxes as a, i (i)}
        {@const target = step === 9 && i === 2 ? -1 : index === i ? (step % 2 ? 1 : -1) : 0}
        {@const vertical = i === 1 || i === 2}
        <div class:target={target !== 0}>
          <svg viewBox="0 0 56 56" aria-hidden="true">
            <rect x="3" y="3" width="50" height="50" rx="9" fill="#09141e" stroke="currentColor" />
            <path d={vertical ? 'M28 9V47' : 'M9 28H47'} stroke="currentColor" stroke-width="3" />
            <circle
              cx={vertical ? 28 : 28 + target * 18}
              cy={vertical ? 28 - target * 18 : 28}
              r="6"
              fill="currentColor"
            />
          </svg>
          {a[1]}
        </div>
      {/each}
    </div>
  {/if}
  {#if message}<p role="status">{message}</p>{/if}
  {#if samples.length}
    <div class="head">
      {#each samples as a, i (i)}
        <span>
          {rcAxes[i]![1]} CH{a.channel} · {a.positive} / {a.trim} / {a.negative || '…'}
          {a.negative ? (a.positive < a.negative !== (!px4 && i === 1) ? '反向' : '正向') : ''}
        </span>
      {/each}
    </div>
  {/if}
  {#if changes.length}
    <div class="diff">
      {#each changes as c, i (c.name)}<span>{i < sent ? '✓ ' : ''}{c.name} · {c.before} → {c.value}</span>{/each}
    </div>
  {/if}
  <div class="scroll">
    <table>
      <thead>
        <tr>
          <th>通道</th><th>映射</th><th>实时 μs</th>
          {#each suffixes as suffix (suffix)}<th>
              <span>
                {(
                  { MIN: '最小', MAX: '最大', TRIM: '中位', DZ: '死区', REV: '反向', REVERSED: '反向' } as Record<
                    string,
                    string
                  >
                )[suffix]} ·
              </span>{suffix}
            </th>{/each}
        </tr>
      </thead>
      <tbody>
        {#each rows as row (row.ch)}
          <tr>
            <td>RC{row.ch}</td><td>{row.axis ?? '—'}</td>
            <td>
              {#if row.live && now - lastSeenMs < 1500}
                <meter min="800" max="2200" value={row.live.raw}></meter> {row.live.raw}
              {:else}—{/if}
            </td>
            {#each row.fields as f (f.name)}
              <td>
                {#if f.value !== null}
                  {@const value = draft[f.name] ?? String(f.value)}
                  {@const reverse = f.suffix === 'REV' || f.suffix === 'REVERSED'}
                  {@const reversed = Number(value) === (px4 ? -1 : 1)}
                  {#if manual && !active}
                    {#if reverse}
                      <button
                        aria-label={f.name}
                        title={f.name}
                        aria-pressed={reversed}
                        onclick={() => (draft[f.name] = String(reversed ? (px4 ? 1 : 0) : px4 ? -1 : 1))}
                      >
                        {reversed ? '反向' : '正向'}
                      </button>
                    {:else}
                      <input
                        aria-label={f.name}
                        title={f.name}
                        type="text"
                        inputmode="numeric"
                        class:dirty={Number(value) !== f.value}
                        {value}
                        oninput={(e) => (draft[f.name] = e.currentTarget.value)}
                      />
                    {/if}
                  {:else}
                    <span title={f.name}>{reverse ? (reversed ? '反向' : '正向') : value}</span>
                  {/if}
                {:else}—{/if}
              </td>
            {/each}
          </tr>
        {/each}
      </tbody>
    </table>
  </div>
  <small>单位 μs · {px4 ? 'REV：1 正向，−1 反向' : 'REVERSED：0 正向，1 反向'} · 悬停查看原始参数名</small>
</section>

<style>
  section {
    font-size: 12px;
    color: #bcd0de;
  }
  .head,
  .diff {
    display: flex;
    align-items: center;
    gap: 8px 16px;
    flex-wrap: wrap;
    margin-bottom: 8px;
  }
  .guide {
    display: flex;
    gap: 20px;
    margin-bottom: 8px;
    color: #839caf;
  }
  .guide div {
    text-align: center;
  }
  .guide svg {
    display: block;
    width: 52px;
  }
  .guide .target {
    color: #54edb1;
  }
  .head b {
    color: #70e2bb;
  }
  .diff {
    color: #ffce84;
    font-family: Consolas, monospace;
    max-height: 140px;
    overflow: auto;
  }
  p {
    color: #ffce84;
  }
  button,
  input[type='text'] {
    color: #d3e8f6;
    border: 1px solid #345069;
    border-radius: 5px;
    background: #10212e;
  }
  button:enabled {
    background: #134937;
    border-color: #2e9b76;
    cursor: pointer;
  }
  button:disabled {
    opacity: 0.55;
  }
  section {
    container-type: inline-size;
  }
  .scroll {
    width: 100%;
    overflow: auto;
    max-height: 52vh;
    border: 1px solid #203848;
    border-radius: 6px;
  }
  table {
    width: 100%;
    white-space: nowrap;
    border-collapse: collapse;
    font-variant-numeric: tabular-nums;
  }
  th {
    position: sticky;
    top: 0;
    background: #142533;
    color: #9cc6df;
    z-index: 1;
  }
  td {
    text-align: center;
    border-bottom: 1px solid #172836;
  }
  td:first-child {
    color: #68d7b6;
  }
  meter {
    width: clamp(60px, 10cqw, 160px);
    vertical-align: middle;
  }
  input[type='text'] {
    width: 100%;
    max-width: 66px;
    min-width: 0;
    box-sizing: border-box;
    padding: 4px;
    text-align: center;
  }
  section td,
  section th {
    padding: 5px 2px;
    font-size: 12px;
  }
  section button {
    font-size: 12px;
    padding: 5px 8px;
  }
  section input.dirty,
  section button[aria-pressed='true'] {
    border-color: #ffc364;
    color: #ffc364;
  }
  @container (max-width:850px) {
    meter,
    th span {
      display: none;
    }
    section td,
    section th {
      font-size: 11px;
    }
    section input[type='text'] {
      width: 48px;
      font-size: 12px;
    }
  }
  small {
    display: block;
    padding: 6px 0;
    color: #91acbf;
  }
</style>
