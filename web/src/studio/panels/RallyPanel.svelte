<script lang="ts">
  /**
   * 集结点面板（Rally Point，对应 MP 的 Plan > Rally Points）。
   *
   * 协议要点（proto/rally.md）：
   *   - idx 从 0 开始，与围栏不同
   *   - 上传没有逐条回执：服务端先写 RALLY_TOTAL 参数再推点
   *   - 清空是把 RALLY_TOTAL 设成 0，不是发 count=0 的点
   */
  import { getPlanning, PointHistory } from '../planning';
  import { onMount } from 'svelte';
  import {
    rallyState,
    requestRallyClear,
    matchesRally,
    requestRallyGet,
    requestRallyUpload,
    type RallyState
  } from '../rallyFeed';
  import type { RallyPointRaw } from '../../lib/decode';

  const planning = getPlanning();
  const REFRESH_MS = 400;

  interface Row extends RallyPointRaw {
    idx: number;
  }

  let snap = $state<{
    points: Row[];
    dir: string;
    stage: string;
    received: number;
    total: number;
    error: string;
    available: boolean;
  }>({
    points: [],
    dir: '',
    stage: 'idle',
    received: 0,
    total: 0,
    error: '',
    available: false
  });

  /** 本地草稿（点「上传」才写入飞控） */
  const history = new PointHistory<Row>();
  let draft = $state<Row[]>([]);
  let dirty = $state(false);
  /**
   * 已发出、等待飞控确认的操作（空串 = 没有）。
   * 请求被接受后草稿必须保留到 stage=done；失败/断线时继续保留并给出原因。
   */
  let pending = $state<'' | 'upload' | 'verify' | 'clear'>('');

  let form = $state({
    lat: '',
    lng: '',
    alt: '80',
    break_alt: '40',
    land_dir: '0',
    flags: '1'
  });

  let note = $state('');

  function snapOf(s: RallyState): Row[] {
    return s.points.map((p, i) => ({ ...p, idx: i }));
  }

  function refresh(): void {
    snap = {
      points: snapOf(rallyState),
      dir: rallyState.dir,
      stage: rallyState.stage,
      received: rallyState.received,
      total: rallyState.total,
      error: rallyState.error,
      available: rallyState.available
    };
    if (pending === 'upload') {
      if (snap.stage === 'failed' || snap.error !== '') {
        // 失败：保留草稿并保持 dirty，轮询不能拿飞控旧值盖掉它
        pending = '';
        dirty = true;
        note = '上传失败：' + (snap.error || '飞控未确认写入') + '，草稿已保留';
      } else if (snap.stage === 'done' && snap.dir === 'upload') {
        if (requestRallyGet()) {
          pending = 'verify';
          note = '已发送，正在回读核对…';
        } else {
          pending = '';
          note = '回读请求未发送，草稿已保留';
        }
      } else if (snap.stage === 'idle' && !snap.available) {
        // 断线/回放切走：feed 已把 running 复位成 idle，本次上传结果未知
        pending = '';
        dirty = true;
        note = '连接已断开：上传结果未确认，草稿已保留，请重连后重新读取飞控';
      }
    } else if (pending === 'verify') {
      if (!snap.available || snap.stage === 'failed') {
        pending = '';
        note = '回读失败，草稿已保留';
      } else if (snap.stage === 'done' && snap.dir === 'download') {
        pending = '';
        const verified = matchesRally(draft, snap.points);
        dirty = !verified;
        if (verified) history.clear();
        note = verified ? '回读一致 · ' + draft.length + ' 个点' : '回读不一致，草稿已保留';
      }
    } else if (pending === 'clear') {
      if (snap.stage === 'failed' || snap.error !== '') {
        pending = '';
        dirty = true;
        note = '清空失败：' + (snap.error || '飞控未确认清空') + '，草稿已保留';
      } else if (snap.stage === 'done' && snap.dir === 'upload') {
        // 服务端清空完成的 progress 也是 dir=upload；只有 pending=clear 才走这里
        pending = '';
        history.clear();
        dirty = false;
        draft = [];
        note = '已清空飞控上的集结点';
      } else if (snap.stage === 'idle' && !snap.available) {
        pending = '';
        dirty = true;
        note = '连接已断开：清空结果未确认，草稿已保留，请重连后重新读取飞控';
      }
    }
    // 等待确认期间草稿不被 400ms 轮询覆盖；只有上传完成（pending 清空且 dirty=false）才跟飞控同步
    if (!dirty && pending === '') draft = snapOf(rallyState);
  }

  /** 严格整数解析：空串、空白、小数、非数字一律返回 null（允许负数） */
  function parseIntStrict(raw: string): number | null {
    const s = raw.trim();
    if (s === '') return null;
    const n = Number(s);
    return Number.isInteger(n) ? n : null;
  }

  function addPoint(): void {
    if (pending !== '') {
      note = '飞控确认前不能修改草稿';
      return;
    }
    const latRaw = form.lat.trim();
    const lngRaw = form.lng.trim();
    if (latRaw === '' || lngRaw === '') {
      note = '经纬度不能为空';
      return;
    }
    const lat = Number(latRaw);
    const lng = Number(lngRaw);
    if (!Number.isFinite(lat) || !Number.isFinite(lng) || lat < -90 || lat > 90 || lng < -180 || lng > 180) {
      note = '经纬度不合法（纬度 -90–90，经度 -180–180）';
      return;
    }
    const alt = parseIntStrict(form.alt);
    if (alt === null || alt < -32768 || alt > 32767) {
      note = '高度必须是 -32768–32767 的整数（米）';
      return;
    }
    const break_alt = parseIntStrict(form.break_alt);
    if (break_alt === null || break_alt < -32768 || break_alt > 32767) {
      note = '断点高度必须是 -32768–32767 的整数（米）';
      return;
    }
    const land_dir = parseIntStrict(form.land_dir);
    if (land_dir === null || land_dir < 0 || land_dir > 35999) {
      note = '降落朝向必须是 0–35999 的整数（厘度）';
      return;
    }
    const flags = parseIntStrict(form.flags);
    if (flags === null || ![1, 2, 4].includes(flags)) {
      note = 'flags 只能是 1（顺风降落）/ 2（立即降落）/ 4（高度框有效）';
      return;
    }
    history.save(draft);
    draft = [...draft, { idx: draft.length, lat, lng, alt, break_alt, land_dir, flags }];
    dirty = true;
    note = '';
  }

  function removeAt(i: number): void {
    if (pending !== '') {
      note = '飞控确认前不能修改草稿';
      return;
    }
    history.save(draft);
    draft = draft.filter((_, k) => k !== i).map((p, k) => ({ ...p, idx: k }));
    dirty = true;
  }

  function clearDraft(): void {
    if (pending !== '') {
      note = '飞控确认前不能修改草稿';
      return;
    }
    history.save(draft);
    draft = [];
    dirty = true;
  }

  function upload(): void {
    if (pending !== '' || rallyState.stage === 'running') return;
    if (draft.length === 0) {
      note = '没有集结点：清空请用「清空飞控」';
      return;
    }
    const ok = requestRallyUpload(
      draft.map(({ lat, lng, alt, break_alt, land_dir, flags }) => ({ lat, lng, alt, break_alt, land_dir, flags }))
    );
    if (!ok) {
      // 未发出：草稿仍在，标成未上传修改，避免轮询把本地改动覆盖掉
      dirty = true;
      note = '发送失败：' + (rallyState.error || '连接不可用：命令未发送') + '，草稿已保留';
      refresh();
      return;
    }
    pending = 'upload';
    // 请求被接受后草稿继续保留（dirty=true），等飞控确认完成才同步/清理
    dirty = true;
    note = '已发送，等待完成';
    refresh();
  }

  function clearOnFc(): void {
    if (pending !== '' || rallyState.stage === 'running') return;
    if (!window.confirm('清空飞控上的全部集结点？')) return;
    if (requestRallyClear()) {
      // 成功确认（progress done）前保留草稿，失败时还能重试/找回
      pending = 'clear';
      note = '已请求清空（RALLY_TOTAL=0），等待飞控确认';
      refresh();
    } else {
      note = '发送失败：' + (rallyState.error || '连接不可用：命令未发送');
      refresh();
    }
  }

  /** 读取飞控：失败时 feed 不置 running，界面不会误显示进度；错误由 snap.error 展示 */
  function readFromFc(): void {
    if (requestRallyGet()) note = '';
    refresh();
  }

  onMount(() => {
    const editor = {
      kind: 'rally' as const,
      get points() {
        return draft.map((p) => ({ lat: p.lat, lon: p.lng }));
      },
      get dirty() {
        return dirty;
      },
      get busy() {
        return pending !== '' || snap.stage === 'running';
      },
      add(lat: number, lon: number) {
        if (this.busy) return;
        form.lat = lat.toFixed(7);
        form.lng = lon.toFixed(7);
        addPoint();
      },
      undo(redo: boolean) {
        if (this.busy) return;
        const next = history.step(draft, redo);
        if (!next) return;
        draft = next;
        dirty = true;
      },
      move(i: number, lat: number, lon: number, first: boolean) {
        if (this.busy || !draft[i]) return;
        if (first) history.save(draft);
        draft[i] = { ...draft[i], lat, lng: lon };
        dirty = true;
      },
      remove(i: number) {
        if (!this.busy) removeAt(i);
      }
    };
    planning.rally = editor;
    const timer = window.setInterval(refresh, REFRESH_MS);
    refresh();
    return () => {
      delete planning.rally;
      window.clearInterval(timer);
    };
  });

  const busy = $derived(snap.stage === 'running');
  const flagsText = (f: number) => (f === 1 ? '顺风降落' : f === 2 ? '立即降落' : f === 4 ? '高度框有效' : String(f));
</script>

<div class="rl">
  <div class="hdr">
    <b>集结点</b>
    <span class="tag" class:on={snap.points.length > 0}>
      {snap.stage === 'idle' && !snap.points.length ? '未读取' : snap.points.length + ' 个'}
    </span>
    {#if !snap.available}<span class="dim">回放/离线：不可写入</span>{/if}
    <span class="grow"></span>
    <button class="tb" onclick={readFromFc} disabled={!snap.available || busy || pending !== ''}>读取飞控</button>
  </div>

  {#if snap.error}<div class="warn">{snap.error}</div>{/if}
  {#if note}<div class="note">{note}</div>{/if}
  {#if snap.stage === 'running'}
    <div class="prog">
      {snap.dir === 'upload' ? '上传' : '下载'}中 {snap.received} / {snap.total || '?'}
    </div>
  {/if}

  <div class="sec">
    <b>飞控上的集结点</b>
    {#if snap.points.length === 0}
      <div class="empty">
        {#if !snap.available}连接飞控后可读取集结点。
        {:else if snap.stage === 'running'}同步中…
        {:else if snap.stage === 'failed'}同步失败，请重新读取。
        {:else if snap.stage === 'done'}飞控中没有集结点。
        {:else}尚未读取，点击「读取飞控」查看。{/if}
      </div>
    {:else}
      {#each snap.points as p (p.idx)}
        <div class="row">
          <span class="idx">#{p.idx}</span>
          <span class="mono">{p.lat.toFixed(6)}, {p.lng.toFixed(6)}</span>
          <span class="dim">alt {p.alt} / break {p.break_alt}</span>
          <span class="dim">{flagsText(p.flags)}</span>
        </div>
      {/each}
    {/if}
  </div>

  <div class="sec">
    <b>本地草稿</b>
    {#if dirty}<span class="tag warn2">有未上传修改</span>{/if}
    {#if draft.length === 0}
      <div class="empty">还没有点。填下面的坐标添加，或点「读取飞控」后再改。</div>
    {:else}
      {#each draft as p, i (i)}
        <div class="row">
          <span class="idx">#{p.idx}</span>
          <span class="mono">{p.lat.toFixed(6)}, {p.lng.toFixed(6)}</span>
          <span class="dim">alt {p.alt} / break {p.break_alt}</span>
          <span class="grow"></span>
          <button class="tb danger" onclick={() => removeAt(i)} disabled={busy || pending !== ''}>删</button>
        </div>
      {/each}
    {/if}
    <div class="form">
      <input placeholder="纬度" bind:value={form.lat} />
      <input placeholder="经度" bind:value={form.lng} />
      <input placeholder="高度m" bind:value={form.alt} title="中转/盘旋高度（相对 home，米）" />
      <input placeholder="断点高度m" bind:value={form.break_alt} title="断点高度（相对 home，米）" />
      <input placeholder="朝向厘度" bind:value={form.land_dir} title="降落朝向，厘度 0-35999（90° = 9000）" />
      <select bind:value={form.flags} title="flags（MAVLink RallyFlags 枚举单值）">
        <option value="1">顺风降落</option>
        <option value="2">立即降落</option>
        <option value="4">高度框有效</option>
      </select>
      <button class="tb" onclick={addPoint} disabled={busy || pending !== ''}>添加</button>
    </div>
  </div>

  <div class="btns">
    <button class="tb primary" onclick={upload} disabled={busy || pending !== '' || !snap.available}>上传草稿</button>
    {#if dirty}
      <button
        class="tb"
        disabled={busy || pending !== ''}
        onclick={() => {
          if (!window.confirm('放弃本地集结点修改，恢复最近一次同步数据？')) return;
          history.clear();
          dirty = false;
          note = '';
          refresh();
        }}
      >
        放弃修改
      </button>
    {/if}
    <button class="tb" onclick={clearDraft} disabled={busy || pending !== ''}>清空草稿</button>
    <button class="tb danger" onclick={clearOnFc} disabled={busy || pending !== '' || !snap.available}>清空飞控</button>
  </div>

  <div class="note">
    清空 = 把 <code>RALLY_TOTAL</code> 写成 0；上传 = 先写 <code>RALLY_TOTAL</code> 等回读确认，再逐条推点。 飞控对
    <code>RALLY_POINT</code> 没有回执，推完即完成。
  </div>
</div>

<style>
  .rl > * {
    flex-shrink: 0;
  }
  .rl .btns,
  .rl .hdr {
    flex-wrap: wrap;
  }
  .rl {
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
    gap: 6px;
  }
  .grow {
    flex: 1;
  }
  .tag {
    font-size: 11px;
    padding: 1px 6px;
    border-radius: 3px;
    background: #16222e;
    color: #8aa4bb;
  }
  .tag.on {
    background: #12301f;
    color: #8ee9b0;
  }
  .tag.warn2 {
    background: #2a2113;
    color: #d9a441;
  }
  .dim {
    color: #5d7486;
    font-size: 11px;
  }
  .mono {
    font-family: ui-monospace, monospace;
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
    color: #5d7486;
    line-height: 1.6;
  }
  .prog {
    font-size: 11px;
    color: #d9a441;
  }
  .sec {
    background: #0b131a;
    border: 1px solid #16222d;
    border-radius: 4px;
    padding: 6px 8px;
    display: flex;
    flex-direction: column;
    gap: 4px;
  }
  .empty {
    color: #5d7486;
    font-size: 11px;
  }
  .row {
    display: flex;
    align-items: center;
    gap: 6px;
    flex-wrap: wrap;
  }
  .idx {
    color: #5d7486;
    font-family: ui-monospace, monospace;
  }
  .form {
    display: flex;
    flex-wrap: wrap;
    gap: 4px;
    margin-top: 4px;
  }
  .form input,
  .form select {
    width: 5.5rem;
    padding: 2px 4px;
    background: #0a1218;
    color: #cfe3f5;
    border: 1px solid #24303d;
    border-radius: 3px;
    font-size: 11px;
    font-family: ui-monospace, monospace;
  }
  .btns {
    display: flex;
    gap: 6px;
    flex-wrap: wrap;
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
  .tb.danger {
    color: #ff9b9b;
  }
  .tb:disabled {
    opacity: 0.45;
    cursor: default;
  }
</style>
