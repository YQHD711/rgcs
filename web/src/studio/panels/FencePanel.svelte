<script lang="ts">
  /**
   * 围栏面板（对应 MP 的 Config > GeoFence）。
   *
   * 圆形和高度通过参数配置，多边形使用独立点集。
   * 重要提醒：围栏默认是**不启用**的（FENCE_ENABLE=0）。很多人以为设了半径就生效，
   * 实际上不打开 FENCE_ENABLE 什么都不会发生。所以面板顶部单独强调这一条。
   */
  import definition from './defs/fence.json';
  import { getPlanning, PointHistory } from '../planning';
  import { onMount } from 'svelte';
  import { enumText } from '../../lib/i18n/lang.svelte';
  import { acquireParams, getParamMeta, getParamValue, paramsState, submitWrite, writeStateOf } from '../paramsFeed';
  import { isPx4Now } from '../autopilotStore.svelte';
  import { PX4_FENCE, PX4_FENCE_HOR, PX4_FENCE_VER } from '../../lib/paramNames';
  import {
    fencePolyState,
    requestFenceClear,
    matchesFence,
    requestFenceGet,
    requestFenceSet,
    type FencePolygonState
  } from '../fenceFeed';
  import type { FencePointRaw } from '../../lib/decode';

  /** 多边形围栏快照（fenceFeed 是普通对象，定时搬进响应式变量） */
  let poly = $state<{
    returnPoint: FencePointRaw | null;
    vertices: FencePointRaw[];
    dir: string;
    stage: string;
    received: number;
    total: number;
    error: string;
    available: boolean;
  }>({
    returnPoint: null,
    vertices: [],
    dir: '',
    stage: 'idle',
    received: 0,
    total: 0,
    error: '',
    available: false
  });
  const history = new PointHistory<FencePointRaw>();
  let polyDraft = $state<FencePointRaw[]>([]);
  let radiusTool = $state(false);
  let polyDirty = $state(false);
  let polyForm = $state({ lat: '', lon: '' });
  let polyNote = $state('');
  /**
   * 已发出、等待飞控确认的围栏操作（空串 = 没有）。
   * 请求被接受后草稿保留到 stage=done；失败/断线时继续保留并给出原因。
   */
  let pending = $state<'' | 'upload' | 'verify' | 'clear'>('');

  function refreshPoly(): void {
    const s: FencePolygonState = fencePolyState;
    poly = {
      returnPoint: s.returnPoint,
      vertices: s.vertices,
      dir: s.dir,
      stage: s.stage,
      received: s.received,
      total: s.total,
      error: s.error,
      available: s.available
    };
    if (pending === 'upload') {
      if (poly.stage === 'failed' || poly.error !== '') {
        // 失败：保留草稿并保持 dirty，轮询不能拿飞控旧顶点盖掉它
        pending = '';
        polyDirty = true;
        polyNote = '上传失败：' + (poly.error || '飞控未确认写入') + '，草稿已保留';
      } else if (poly.stage === 'done' && poly.dir === 'upload') {
        if (requestFenceGet()) {
          pending = 'verify';
          polyNote = '已发送，正在回读核对…';
        } else {
          pending = '';
          polyNote = '回读请求未发送，草稿已保留';
        }
      } else if (poly.stage === 'idle' && !poly.available) {
        // 断线/回放切走：feed 已把 running 复位成 idle，本次上传结果未知
        pending = '';
        polyDirty = true;
        polyNote = '连接已断开：上传结果未确认，草稿已保留，请重连后重新读取飞控';
      }
    } else if (pending === 'verify') {
      if (!poly.available || poly.stage === 'failed') {
        pending = '';
        polyNote = '回读失败，草稿已保留';
      } else if (poly.stage === 'done' && poly.dir === 'download') {
        pending = '';
        const verified = matchesFence(polyDraft, poly.vertices);
        polyDirty = !verified;
        if (verified) history.clear();
        polyNote = verified ? '回读一致 · ' + polyDraft.length + ' 个点' : '回读不一致，草稿已保留';
      }
    } else if (pending === 'clear') {
      if (poly.stage === 'failed' || poly.error !== '') {
        pending = '';
        polyDirty = true;
        polyNote = '清空失败：' + (poly.error || '飞控未确认清空') + '，草稿已保留';
      } else if (poly.stage === 'done' && poly.dir === 'upload') {
        // 服务端清空完成的 progress 也是 dir=upload；只有 pending=clear 才走这里
        pending = '';
        history.clear();
        polyDirty = false;
        polyDraft = [];
        polyNote = '已清空飞控上的多边形围栏';
      } else if (poly.stage === 'idle' && !poly.available) {
        pending = '';
        polyDirty = true;
        polyNote = '连接已断开：清空结果未确认，草稿已保留，请重连后重新读取飞控';
      }
    }
    // 等待确认期间草稿不被 400ms 轮询覆盖；只有上传完成（pending 清空且 polyDirty=false）才跟飞控同步
    if (!polyDirty && pending === '') polyDraft = s.vertices.map((p) => ({ ...p }));
  }

  function addVertex(): void {
    if (pending !== '') {
      polyNote = '飞控确认前不能修改草稿';
      return;
    }
    const latRaw = polyForm.lat.trim();
    const lonRaw = polyForm.lon.trim();
    if (latRaw === '' || lonRaw === '') {
      polyNote = '经纬度不能为空';
      return;
    }
    const lat = Number(latRaw);
    const lon = Number(lonRaw);
    if (!Number.isFinite(lat) || !Number.isFinite(lon) || lat < -90 || lat > 90 || lon < -180 || lon > 180) {
      polyNote = '经纬度不合法（纬度 -90–90，经度 -180–180）';
      return;
    }
    history.save(polyDraft);
    polyDraft = [...polyDraft, { lat, lon }];
    polyDirty = true;
    polyNote = '';
  }

  function removeVertex(i: number): void {
    if (pending !== '') {
      polyNote = '飞控确认前不能修改草稿';
      return;
    }
    history.save(polyDraft);
    polyDraft = polyDraft.filter((_, k) => k !== i);
    polyDirty = true;
  }

  function uploadPoly(): void {
    if (pending !== '' || fencePolyState.stage === 'running') return;
    if (polyDraft.length < 3) {
      polyNote = '多边形至少 3 个顶点';
      return;
    }
    const vertices = polyDraft.map((p) => ({ ...p }));
    const ok = requestFenceSet(vertices);
    if (!ok) {
      // 未发出：草稿仍在，标成未上传修改，避免轮询把本地改动覆盖掉
      polyDirty = true;
      refreshPoly();
      polyNote = '发送失败：' + (fencePolyState.error || '连接不可用：命令未发送') + '，草稿已保留';
      return;
    }
    pending = 'upload';
    // 请求被接受后草稿继续保留（polyDirty=true），等飞控确认完成才同步/清理
    polyDirty = true;
    polyNote = `已发送，等待完成：将写入 ${vertices.length + 2} 条 FENCE_POINT（含 return point 与闭合点）`;
    refreshPoly();
  }

  function clearPolyOnFc(): void {
    if (pending !== '' || fencePolyState.stage === 'running') return;
    if (!window.confirm('清空飞控上的多边形围栏（FENCE_TOTAL=0）？')) return;
    if (requestFenceClear()) {
      // 成功确认（progress done）前保留草稿，失败时还能重试/找回
      pending = 'clear';
      polyNote = '已请求清空（FENCE_TOTAL=0），等待飞控确认';
      refreshPoly();
    } else {
      refreshPoly();
      polyNote = '发送失败：' + (fencePolyState.error || '连接不可用：命令未发送') + '，草稿已保留';
    }
  }

  /** 读取飞控：失败时 feed 不置 running，界面不会误显示进度；错误由 poly.error 展示 */
  function readPoly(): void {
    if (requestFenceGet()) polyNote = '';
    refreshPoly();
  }

  const planning = getPlanning();
  const REFRESH_MS = 400;

  /** 当前是不是 PX4：PX4 的围栏参数是 GF_*，只有 4 个，且没有总开关 */
  const px4 = $derived(isPx4Now());

  interface Row {
    param: string;
    label: string;
    hint: string;
    kind: 'enum' | 'number' | 'bitmask';
    value: number | null;
    draft: string;
    write: string;
    options?: { v: number; text: string }[];
  }

  const FENCE_BITS = definition.groups.flatMap((g) => g.items).find((i) => i.param === 'FENCE_TYPE')!.bits!;

  /**
   * PX4 的围栏参数表。
   *
   * 名字全部来自 src/lib/paramNames.ts 的 PX4_FENCE，而那边的每一项都由
   * scripts/check-px4-params.mjs 对照 data/px4-params-1.18.txt 校验过。
   * **1.18 里只有 4 个 GF_***（GF_ACTION / GF_MAX_HOR_DIST / GF_MAX_VER_DIST / GF_SOURCE），
   * 没有 FENCE_ENABLE 那种总开关 —— 半径/高度填 0 就是关闭。
   *
   * 全部按 number 处理：参数清单里只有名字，没有枚举/位掩码定义（我们的 pdef 是 ArduPilot 的），
   * 所以不给下拉，避免"猜一套取值含义"。
   */
  const PX4_SPEC: Omit<Row, 'value' | 'draft' | 'write' | 'options'>[] = PX4_FENCE.map((p) => ({
    param: p.name,
    label: p.label,
    hint: p.hint,
    kind: 'number' as const
  }));

  const SPEC: Omit<Row, 'value' | 'draft' | 'write' | 'options'>[] = [
    { param: 'FENCE_ENABLE', label: '总开关', hint: '必须为 1 围栏才会生效', kind: 'enum' },
    { param: 'FENCE_TYPE', label: '围栏类型', hint: '按位选择要启用哪些围栏', kind: 'bitmask' },
    { param: 'FENCE_ACTION', label: '越界动作', hint: '0=只报告 1=RTL 2=Land 3=RTL或Land 4=SmartRTL', kind: 'enum' },
    { param: 'FENCE_RADIUS', label: '圆半径', hint: '以 home 为圆心的水平距离（米）', kind: 'number' },
    { param: 'FENCE_ALT_MAX', label: '最高高度', hint: '相对 home 的最大高度（米）', kind: 'number' },
    { param: 'FENCE_MARGIN', label: '容差', hint: '触发前的容差距离（米），太小会误触发', kind: 'number' }
  ];

  let rows = $state<Row[]>([]);
  let ready = $state(false);

  function build(): void {
    const out: Row[] = [];
    for (const s of px4 ? PX4_SPEC : SPEC) {
      const meta = getParamMeta(s.param);
      const v = getParamValue(s.param);
      // 参数不存在就跳过（不同固件版本的围栏参数集合不同）。
      // **判据带上"飞控里有值"**：PX4 的参数不在我们的 pdef 里（pdef 是 ArduPilot 的），
      // 只按 pdef 过滤会让 PX4 上一条围栏参数都不显示。
      if (meta === null && v === null) continue;
      const w = writeStateOf(s.param);
      const prev = rows.find((r) => r.param === s.param);
      out.push({
        ...s,
        value: v,
        draft: prev && prev.draft !== String(prev.value ?? '') && prev.value === v ? prev.draft : String(v ?? ''),
        write: w === undefined ? '' : w.phase === 'sending' ? '写入中' : w.phase === 'failed' ? '失败' : 'OK',
        // 枚举/位掩码的选项来自 pdef 的 values / bitmask（PX4 没有 pdef 条目，所以是空数组）
        options:
          s.kind === 'bitmask'
            ? FENCE_BITS.map((b) => ({ v: 1 << b.bit, text: b.text }))
            : (meta?.values ?? []).map((o) => ({ v: o.value, text: o.text, text_en: o.text_en }))
      });
    }
    rows = out;
    ready = out.length > 0;
  }

  function commit(row: Row, raw: string): void {
    const s = raw.trim();
    // 空串 Number('') === 0，会把清空的输入框当成写 0
    if (s === '') return;
    const v = Number(s);
    if (!Number.isFinite(v)) return;
    submitWrite(row.param, v);
  }

  /** 位掩码：翻转某一位后用位运算合成整数再写 */
  function toggleBit(row: Row, bit: number): void {
    if (row.value === null || row.write === '写入中') return;
    const cur = row.value;
    const next = (cur & (1 << bit)) !== 0 ? cur & ~(1 << bit) : cur | (1 << bit);
    submitWrite(row.param, next);
  }

  onMount(() => {
    const editor = {
      kind: 'fence' as const,
      get radius() {
        if (!radiusTool) return null;
        const row = rows.find((r) => r.param === 'FENCE_RADIUS');
        return Number(row?.draft) || row?.value || 0;
      },
      resize(meters: number) {
        const row = rows.find((r) => r.param === 'FENCE_RADIUS');
        if (row && radiusTool && Number.isFinite(meters)) {
          row.draft = String(Math.max(30, Math.min(10000, Math.round(meters))));
        }
      },
      get points() {
        return polyDraft;
      },
      get dirty() {
        return polyDirty;
      },
      get busy() {
        return pending !== '' || poly.stage === 'running';
      },
      add(lat: number, lon: number) {
        if (this.busy) return;
        polyForm.lat = lat.toFixed(7);
        polyForm.lon = lon.toFixed(7);
        addVertex();
      },
      undo(redo: boolean) {
        if (this.busy) return;
        const next = history.step(polyDraft, redo);
        if (!next) return;
        polyDraft = next;
        polyDirty = true;
      },
      move(i: number, lat: number, lon: number, first: boolean) {
        if (this.busy || !polyDraft[i]) return;
        if (first) history.save(polyDraft);
        polyDraft[i] = { ...polyDraft[i], lat, lon };
        polyDirty = true;
      },
      remove(i: number) {
        if (!this.busy) removeVertex(i);
      }
    };
    planning.fence = editor;
    const release = acquireParams();
    const timer = window.setInterval(() => {
      build();
      refreshPoly();
    }, REFRESH_MS);
    build();
    refreshPoly();
    return () => {
      delete planning.fence;
      window.clearInterval(timer);
      release();
    };
  });

  /**
   * 表单能显示（有 pdef 元数据）但**一个值都没读到**。
   *
   * 这是实际会发生的情况：没连飞控、或链路刚起来参数还没推。
   * 界面上会渲染出完整表单但每项都是 `—`——不说一句用户会以为是读数失败。
   */
  const valueMissing = $derived(ready && rows.every((r) => r.value === null));

  /** 从已经建好（并随 build 刷新）的 rows 里取值 —— 直接读 getParamValue 不会触发重渲染 */
  function rowVal(param: string): number | null {
    return rows.find((r) => r.param === param)?.value ?? null;
  }

  /**
   * 围栏是否生效。
   *
   * ArduPilot 看 FENCE_ENABLE 这个显式开关；
   * PX4 **没有开关**：GF_MAX_HOR_DIST / GF_MAX_VER_DIST 任一大于 0 才算配了围栏，
   * 全 0 就是关着。这个差异写在这里，免得有人以为 PX4 也少开了一个开关。
   */
  const enabled = $derived(
    px4 ? (rowVal(PX4_FENCE_HOR) ?? 0) > 0 || (rowVal(PX4_FENCE_VER) ?? 0) > 0 : (rowVal('FENCE_ENABLE') ?? 0) > 0.5
  );
  const radius = $derived(px4 ? (rowVal(PX4_FENCE_HOR) ?? 0) : (rowVal('FENCE_RADIUS') ?? 0));
</script>

<div class="gf">
  <div class="hdr">
    <b>地理围栏</b>
    <span class="tag" class:on={enabled}>{enabled ? '已启用' : '未启用'}</span>
    {#if enabled && radius > 0}<span class="dim">半径 {radius.toFixed(0)} m</span>{/if}
  </div>

  {#if valueMissing}
    <div class="warn">
      参数定义已就绪，但<strong>还没从飞控读到值</strong>（下面每项都显示 —）。 检查链路是否连通，或等参数推完。
    </div>
  {/if}

  {#if !enabled && !valueMissing}
    <div class="warn">
      {#if px4}
        围栏<strong>未启用</strong>：这一侧没有总开关，<strong>半径和高度都是 0 就等于没配</strong>。 把
        <code>GF_MAX_HOR_DIST</code>（水平半径）或 <code>GF_MAX_VER_DIST</code>（最高高度）填成大于 0 的值才生效。
      {:else}
        围栏<strong>未启用</strong>。设了半径/高度也不会生效——必须把「总开关」改成 1。
      {/if}
    </div>
  {/if}

  {#if !ready}
    <!-- 这一段几乎不会出现：ready 的判断是「pdef 里有这些参数就算 ready」，
         而围栏参数在参数元数据里是有的，所以即使没连飞控
         也会渲染出完整表单（只是值显示 —）。
         真正会走到这里的只有「pdef 里完全没有这些参数」——比如换了个
         没有围栏功能的固件。保留它是为了那种情况不说假话。 -->
    <div class="empty">
      {#if paramsState.stage === 'idle'}
        未连接飞控，且这份 pdef 里也没有围栏参数 —— 两处都拿不到，无法显示。
      {:else}
        参数正在拉取（{paramsState.received} / {paramsState.total || '?'}），但这个固件的 pdef 里没有围栏参数。
      {/if}
    </div>
  {:else}
    {#each rows as r (r.param)}
      <div class="item" class:primary={radiusTool && r.param === 'FENCE_RADIUS'}>
        <div class="ih">
          <span class="lbl" title={r.hint}>{r.label}</span>
          <span class="pn">{r.param}</span>
          <span class="grow"></span>
          <span class="st" class:ok={r.write === 'OK'} class:bad={r.write === '失败'}>{r.write}</span>
        </div>

        {#if r.kind === 'bitmask'}
          <div class="bits">
            {#each r.options ?? [] as o (o.v)}
              <label class="bit">
                <input
                  type="checkbox"
                  disabled={r.value === null || r.write === '写入中'}
                  checked={((r.value ?? 0) & o.v) !== 0}
                  onchange={() => toggleBit(r, Math.log2(o.v))}
                />
                {enumText(o)}
              </label>
            {/each}
          </div>
          <div class="cur">当前值：{r.value ?? '—'}</div>
        {:else if r.kind === 'enum' && r.options && r.options.length > 0}
          <select value={String(r.value ?? '')} onchange={(e) => commit(r, e.currentTarget.value)}>
            {#each r.options as o (o.v)}
              <option value={String(o.v)}>{o.v} · {enumText(o)}</option>
            {/each}
          </select>
        {:else}
          <div class="numrow">
            <input
              type="text"
              inputmode="decimal"
              bind:value={r.draft}
              onkeydown={(e) => {
                if (e.key === 'Enter') commit(r, r.draft);
              }}
            />
            <span class="unit">m</span>
            <button class="tb" onclick={() => commit(r, r.draft)}>应用</button>
          </div>
        {/if}
        {#if planning.mode === 'fence' && r.param === 'FENCE_RADIUS'}
          <button class="tb" disabled={r.value === null} onclick={() => (radiusTool = !radiusTool)}>
            {radiusTool ? '返回多边形编辑' : '在地图调整半径'}
          </button>
          {#if radiusTool}<div class="hint">预览范围 30–10000 m。点「应用」才写入半径。</div>{/if}
        {/if}
        <div class="hint">{r.hint}</div>
      </div>
    {/each}
  {/if}

  {#if !px4}
    <div class="item" class:primary={planning.mode === 'fence' && !radiusTool}>
      <div class="ih">
        <span class="lbl">多边形围栏</span>
        <span class="pn">FENCE_POINT 兼容协议</span>
        <span class="grow"></span>
        {#if poly.stage === 'running'}<span class="st">
            {poly.dir === 'upload' ? '上传' : '读取'}中 {poly.received}/{poly.total || '?'}
          </span>{/if}
        <button class="tb" onclick={readPoly} disabled={poly.stage === 'running'}>读取飞控</button>
      </div>
      {#if poly.error}<div class="hint bad">{poly.error}</div>{/if}
      {#if polyNote}<div
          class="hint"
          class:bad={polyNote.startsWith('上传失败') ||
            polyNote.startsWith('清空失败') ||
            polyNote.startsWith('发送失败') ||
            polyNote.startsWith('连接已断开')}
        >
          {polyNote}
        </div>{/if}

      <div class="cur">
        飞控当前：{poly.vertices.length} 个顶点
        {#if poly.returnPoint}（return point {poly.returnPoint.lat.toFixed(5)}, {poly.returnPoint.lon.toFixed(5)}）{/if}
        {#if poly.vertices.length === 0}（没有多边形围栏）{/if}
      </div>

      {#if polyDraft.length > 0}
        <div class="vertices">
          {#each polyDraft as p, i (i)}
            <div class="vrow">
              <span class="pn">#{i + 1}</span>
              <span class="pn">{p.lat.toFixed(6)}, {p.lon.toFixed(6)}</span>
              <span class="grow"></span>
              <button class="tb" onclick={() => removeVertex(i)} disabled={poly.stage === 'running' || pending !== ''}>
                删
              </button>
            </div>
          {/each}
        </div>
      {/if}

      <div class="numrow">
        <input placeholder="纬度" bind:value={polyForm.lat} />
        <input placeholder="经度" bind:value={polyForm.lon} />
        <button class="tb" onclick={addVertex} disabled={poly.stage === 'running' || pending !== ''}>加顶点</button>
      </div>
      <div class="numrow">
        <button
          class="tb"
          onclick={uploadPoly}
          disabled={poly.stage === 'running' || pending !== '' || !poly.available}
        >
          上传多边形
        </button>
        <button
          class="tb"
          onclick={clearPolyOnFc}
          disabled={poly.stage === 'running' || pending !== '' || !poly.available}
        >
          清空多边形
        </button>
        {#if polyDirty}
          <button
            class="tb"
            disabled={pending !== '' || poly.stage === 'running'}
            onclick={() => {
              if (!window.confirm('放弃本地顶点修改，恢复最近一次同步数据？')) return;
              history.clear();
              polyDirty = false;
              polyNote = '';
              refreshPoly();
            }}
          >
            放弃修改
          </button>
          <span class="hint">有未上传修改</span>
        {/if}
      </div>
      <div class="hint">至少 3 个顶点。上传后仍需启用区域围栏和总开关。返回点由后端按顶点均值生成。</div>
    </div>
  {/if}

  {#if px4}
    <div class="note">
      围栏就这 4 个参数：<code>GF_ACTION</code>（越界动作）、<code>GF_MAX_HOR_DIST</code>（水平半径）、
      <code>GF_MAX_VER_DIST</code>（最高高度）、<code>GF_SOURCE</code>（用哪个位置估计判围栏）。
      <b>半径/高度为 0 即关闭</b>，容差由飞控内部固定。多边形围栏走的是另一套机制（围栏文件 / 任务围栏）， 不在这 4
      个参数里，所以这里不提供。
    </div>
  {:else}
    <div class="note">
      多边形围栏走 <code>FENCE_POINT</code> 兼容协议（ArduPilot 4.x <code>handle_msg_fence_point</code>）： 上传前先写
      <code>FENCE_TOTAL</code>
      且必须等于「顶点数 + 2」，飞控对每条点<b>没有回执</b>， 出错只发 STATUSTEXT。
    </div>
  {/if}
</div>

<style>
  .item.primary {
    order: -1;
    border-color: #97733d;
  }
  .gf > * {
    flex-shrink: 0;
  }
  .gf .numrow,
  .gf .ih,
  .gf .vrow {
    flex-wrap: wrap;
  }
  .gf .numrow input {
    min-width: 0;
    flex: 1 1 80px;
  }
  .gf {
    height: 100%;
    overflow: auto;
    padding: 8px 8px 72px;
    font-size: 12px;
    display: flex;
    flex-direction: column;
    gap: 6px;
  }
  .hdr {
    display: flex;
    align-items: center;
    gap: 8px;
  }
  .tag {
    font-size: 11px;
    padding: 1px 6px;
    border-radius: 3px;
    background: #3a1d1d;
    color: #ff9b9b;
  }
  .tag.on {
    background: #12301f;
    color: #8ee9b0;
  }
  .dim {
    color: #5d7486;
    font-size: 11px;
  }
  .warn {
    font-size: 11px;
    color: #d9a441;
    background: #2a2113;
    border: 1px solid #4a3a1d;
    border-radius: 3px;
    padding: 5px 7px;
    line-height: 1.6;
  }
  .empty {
    color: #5d7486;
    font-size: 11px;
  }
  .item {
    background: #0b131a;
    border: 1px solid #16222d;
    border-radius: 4px;
    padding: 6px 8px;
  }
  .ih {
    display: flex;
    align-items: center;
    gap: 6px;
  }
  .lbl {
    color: #c9d7e2;
  }
  .pn {
    color: #5d7486;
    font-size: 11px;
    font-family: ui-monospace, monospace;
  }
  .grow {
    flex: 1;
  }
  .st {
    font-size: 11px;
  }
  .st.ok {
    color: #35d07f;
  }
  .st.bad {
    color: #ff6b6b;
  }
  .bits {
    display: flex;
    flex-wrap: wrap;
    gap: 4px 10px;
    margin-top: 4px;
  }
  .bit {
    display: flex;
    align-items: center;
    gap: 4px;
    font-size: 11px;
    color: #8aa4bb;
  }
  .cur {
    font-size: 11px;
    color: #5d7486;
    margin-top: 2px;
  }
  .numrow {
    display: flex;
    align-items: center;
    gap: 4px;
    margin-top: 4px;
  }
  .numrow input {
    width: 7rem;
    padding: 2px 4px;
    background: #0a1218;
    color: #cfe3f5;
    border: 1px solid #24303d;
    border-radius: 3px;
    font-family: ui-monospace, monospace;
  }
  .unit {
    color: #5d7486;
    font-size: 11px;
  }
  select {
    margin-top: 4px;
    padding: 2px 4px;
    background: #0a1218;
    color: #cfe3f5;
    border: 1px solid #24303d;
    border-radius: 3px;
    font-size: 11px;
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
  .hint {
    font-size: 11px;
    color: #5d7486;
    margin-top: 3px;
  }
  .note {
    font-size: 11px;
    color: #5d7486;
    line-height: 1.6;
    margin-top: 4px;
  }
  .hint.bad {
    color: #ff8f8f;
  }
  .vertices {
    display: flex;
    flex-direction: column;
    gap: 2px;
    margin-top: 4px;
  }
  .vrow {
    display: flex;
    align-items: center;
    gap: 6px;
  }
</style>
