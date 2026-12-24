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
  import { t } from '../../lib/i18n/lang.svelte';
  import type { MessageKey, MessageParams } from '../../lib/i18n/translate';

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

  type UiNote = { key: MessageKey; params?: MessageParams };
  let note = $state<UiNote | null>(null);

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
        note =
          snap.error !== ''
            ? { key: 'full.full-big-c.rally.note.uploadFail', params: { error: snap.error } }
            : { key: 'full.full-big-c.rally.note.uploadFailNoConfirm' };
      } else if (snap.stage === 'done' && snap.dir === 'upload') {
        if (requestRallyGet()) {
          pending = 'verify';
          note = { key: 'full.full-big-c.rally.note.sentVerify' };
        } else {
          pending = '';
          note = { key: 'full.full-big-c.rally.note.verifyNotSent' };
        }
      } else if (snap.stage === 'idle' && !snap.available) {
        // 断线/回放切走：feed 已把 running 复位成 idle，本次上传结果未知
        pending = '';
        dirty = true;
        note = { key: 'full.full-big-c.rally.note.disconnectedUpload' };
      }
    } else if (pending === 'verify') {
      if (!snap.available || snap.stage === 'failed') {
        pending = '';
        note = { key: 'full.full-big-c.rally.note.verifyFailed' };
      } else if (snap.stage === 'done' && snap.dir === 'download') {
        pending = '';
        const verified = matchesRally(draft, snap.points);
        dirty = !verified;
        if (verified) history.clear();
        note = verified
          ? { key: 'full.full-big-c.rally.note.verifyMatch', params: { n: draft.length } }
          : { key: 'full.full-big-c.rally.note.verifyMismatch' };
      }
    } else if (pending === 'clear') {
      if (snap.stage === 'failed' || snap.error !== '') {
        pending = '';
        dirty = true;
        note =
          snap.error !== ''
            ? { key: 'full.full-big-c.rally.note.clearFail', params: { error: snap.error } }
            : { key: 'full.full-big-c.rally.note.clearFailNoConfirm' };
      } else if (snap.stage === 'done' && snap.dir === 'upload') {
        // 服务端清空完成的 progress 也是 dir=upload；只有 pending=clear 才走这里
        pending = '';
        history.clear();
        dirty = false;
        draft = [];
        note = { key: 'full.full-big-c.rally.note.cleared' };
      } else if (snap.stage === 'idle' && !snap.available) {
        pending = '';
        dirty = true;
        note = { key: 'full.full-big-c.rally.note.disconnectedClear' };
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
      note = { key: 'full.full-big-c.rally.note.locked' };
      return;
    }
    const latRaw = form.lat.trim();
    const lngRaw = form.lng.trim();
    if (latRaw === '' || lngRaw === '') {
      note = { key: 'full.full-big-c.rally.note.latLngEmpty' };
      return;
    }
    const lat = Number(latRaw);
    const lng = Number(lngRaw);
    if (!Number.isFinite(lat) || !Number.isFinite(lng) || lat < -90 || lat > 90 || lng < -180 || lng > 180) {
      note = { key: 'full.full-big-c.rally.note.latLngInvalid' };
      return;
    }
    const alt = parseIntStrict(form.alt);
    if (alt === null || alt < -32768 || alt > 32767) {
      note = { key: 'full.full-big-c.rally.note.altInt' };
      return;
    }
    const break_alt = parseIntStrict(form.break_alt);
    if (break_alt === null || break_alt < -32768 || break_alt > 32767) {
      note = { key: 'full.full-big-c.rally.note.breakAltInt' };
      return;
    }
    const land_dir = parseIntStrict(form.land_dir);
    if (land_dir === null || land_dir < 0 || land_dir > 35999) {
      note = { key: 'full.full-big-c.rally.note.landDirInt' };
      return;
    }
    const flags = parseIntStrict(form.flags);
    if (flags === null || ![1, 2, 4].includes(flags)) {
      note = { key: 'full.full-big-c.rally.note.flagsInvalid' };
      return;
    }
    history.save(draft);
    draft = [...draft, { idx: draft.length, lat, lng, alt, break_alt, land_dir, flags }];
    dirty = true;
    note = null;
  }

  function removeAt(i: number): void {
    if (pending !== '') {
      note = { key: 'full.full-big-c.rally.note.locked' };
      return;
    }
    history.save(draft);
    draft = draft.filter((_, k) => k !== i).map((p, k) => ({ ...p, idx: k }));
    dirty = true;
  }

  function clearDraft(): void {
    if (pending !== '') {
      note = { key: 'full.full-big-c.rally.note.locked' };
      return;
    }
    history.save(draft);
    draft = [];
    dirty = true;
  }

  function upload(): void {
    if (pending !== '' || rallyState.stage === 'running') return;
    if (draft.length === 0) {
      note = { key: 'full.full-big-c.rally.note.noPoints' };
      return;
    }
    const ok = requestRallyUpload(
      draft.map(({ lat, lng, alt, break_alt, land_dir, flags }) => ({ lat, lng, alt, break_alt, land_dir, flags }))
    );
    if (!ok) {
      // 未发出：草稿仍在，标成未上传修改，避免轮询把本地改动覆盖掉
      dirty = true;
      note =
        rallyState.error !== ''
          ? { key: 'full.full-big-c.rally.note.sendFail', params: { error: rallyState.error } }
          : { key: 'full.full-big-c.rally.note.sendFailUnavailable' };
      refresh();
      return;
    }
    pending = 'upload';
    // 请求被接受后草稿继续保留（dirty=true），等飞控确认完成才同步/清理
    dirty = true;
    note = { key: 'full.full-big-c.rally.note.uploadSent' };
    refresh();
  }

  function clearOnFc(): void {
    if (pending !== '' || rallyState.stage === 'running') return;
    if (!window.confirm(t('full.full-big-c.rally.confirm.clear'))) return;
    if (requestRallyClear()) {
      // 成功确认（progress done）前保留草稿，失败时还能重试/找回
      pending = 'clear';
      note = { key: 'full.full-big-c.rally.note.clearRequested' };
      refresh();
    } else {
      note =
        rallyState.error !== ''
          ? { key: 'full.full-big-c.rally.note.clearSendFail', params: { error: rallyState.error } }
          : { key: 'full.full-big-c.rally.note.clearSendFailUnavailable' };
      refresh();
    }
  }

  /** 读取飞控：失败时 feed 不置 running，界面不会误显示进度；错误由 snap.error 展示 */
  function readFromFc(): void {
    if (requestRallyGet()) note = null;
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
  const flagsText = (f: number) =>
    f === 1
      ? t('full.full-big-c.rally.flags.tailwind')
      : f === 2
        ? t('full.full-big-c.rally.flags.landNow')
        : f === 4
          ? t('full.full-big-c.rally.flags.altFrame')
          : String(f);
</script>

<div class="rl">
  <div class="hdr">
    <b>{t('full.full-big-c.rally.title')}</b>
    <span class="tag" class:on={snap.points.length > 0}>
      {snap.stage === 'idle' && !snap.points.length
        ? t('full.full-big-c.rally.tag.unread')
        : t('full.full-big-c.rally.tag.count', { n: snap.points.length })}
    </span>
    {#if !snap.available}<span class="dim">{t('full.full-big-c.rally.offline')}</span>{/if}
    <span class="grow"></span>
    <button class="tb" onclick={readFromFc} disabled={!snap.available || busy || pending !== ''}>
      {t('full.full-big-c.rally.btn.readFc')}
    </button>
  </div>

  {#if snap.error}<div class="warn">{snap.error}</div>{/if}
  {#if note}<div class="note">{t(note.key, note.params)}</div>{/if}
  {#if snap.stage === 'running'}
    <div class="prog">
      {snap.dir === 'upload'
        ? t('full.full-big-c.rally.progress.upload', { received: snap.received, total: snap.total || '?' })
        : t('full.full-big-c.rally.progress.download', { received: snap.received, total: snap.total || '?' })}
    </div>
  {/if}

  <div class="sec">
    <b>{t('full.full-big-c.rally.fcSection')}</b>
    {#if snap.points.length === 0}
      <div class="empty">
        {#if !snap.available}{t('full.full-big-c.rally.empty.connect')}
        {:else if snap.stage === 'running'}{t('full.full-big-c.rally.empty.syncing')}
        {:else if snap.stage === 'failed'}{t('full.full-big-c.rally.empty.syncFailed')}
        {:else if snap.stage === 'done'}{t('full.full-big-c.rally.empty.none')}
        {:else}{t('full.full-big-c.rally.empty.notRead')}{/if}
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
    <b>{t('full.full-big-c.rally.draftSection')}</b>
    {#if dirty}<span class="tag warn2">{t('full.full-big-c.rally.draftDirty')}</span>{/if}
    {#if draft.length === 0}
      <div class="empty">{t('full.full-big-c.rally.draftEmpty')}</div>
    {:else}
      {#each draft as p, i (i)}
        <div class="row">
          <span class="idx">#{p.idx}</span>
          <span class="mono">{p.lat.toFixed(6)}, {p.lng.toFixed(6)}</span>
          <span class="dim">alt {p.alt} / break {p.break_alt}</span>
          <span class="grow"></span>
          <button class="tb danger" onclick={() => removeAt(i)} disabled={busy || pending !== ''}>
            {t('full.full-big-c.rally.btn.remove')}
          </button>
        </div>
      {/each}
    {/if}
    <div class="form">
      <input placeholder={t('full.full-big-c.rally.ph.lat')} bind:value={form.lat} />
      <input placeholder={t('full.full-big-c.rally.ph.lng')} bind:value={form.lng} />
      <input
        placeholder={t('full.full-big-c.rally.ph.alt')}
        bind:value={form.alt}
        title={t('full.full-big-c.rally.alt.title')}
      />
      <input
        placeholder={t('full.full-big-c.rally.ph.breakAlt')}
        bind:value={form.break_alt}
        title={t('full.full-big-c.rally.breakAlt.title')}
      />
      <input
        placeholder={t('full.full-big-c.rally.ph.landDir')}
        bind:value={form.land_dir}
        title={t('full.full-big-c.rally.landDir.title')}
      />
      <select bind:value={form.flags} title={t('full.full-big-c.rally.flags.title')}>
        <option value="1">{t('full.full-big-c.rally.flags.tailwind')}</option>
        <option value="2">{t('full.full-big-c.rally.flags.landNow')}</option>
        <option value="4">{t('full.full-big-c.rally.flags.altFrame')}</option>
      </select>
      <button class="tb" onclick={addPoint} disabled={busy || pending !== ''}>
        {t('full.full-big-c.rally.btn.add')}
      </button>
    </div>
  </div>

  <div class="btns">
    <button class="tb primary" onclick={upload} disabled={busy || pending !== '' || !snap.available}>
      {t('full.full-big-c.rally.btn.upload')}
    </button>
    {#if dirty}
      <button
        class="tb"
        disabled={busy || pending !== ''}
        onclick={() => {
          if (!window.confirm(t('full.full-big-c.rally.confirm.discard'))) return;
          history.clear();
          dirty = false;
          note = null;
          refresh();
        }}
      >
        {t('full.full-big-c.rally.btn.discard')}
      </button>
    {/if}
    <button class="tb" onclick={clearDraft} disabled={busy || pending !== ''}>
      {t('full.full-big-c.rally.btn.clearDraft')}
    </button>
    <button class="tb danger" onclick={clearOnFc} disabled={busy || pending !== '' || !snap.available}>
      {t('full.full-big-c.rally.btn.clearFc')}
    </button>
  </div>

  <div class="note">
    {t('full.full-big-c.rally.note.protocol.lead')}<code>RALLY_TOTAL</code>{t(
      'full.full-big-c.rally.note.protocol.mid1'
    )}<code>RALLY_TOTAL</code>{t('full.full-big-c.rally.note.protocol.mid2')}<code>RALLY_POINT</code>{t(
      'full.full-big-c.rally.note.protocol.tail'
    )}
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
