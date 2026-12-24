<script lang="ts">
  /**
   * OSD 屏幕面板：原生实现 ArduPilot OSD5 / OSD6 的 18 个可调参数槽位编辑器。
   *
   * - 离线：编辑、JSON 项目保存/载入、数字 .param 导入/导出（不写飞控、不依赖连接）；
   * - 在线：经 RGCS 自己的 /ws + gcsd 链路读取/写入（osd.read / osd.write），
   *   写入前必须经过差异确认对话框（服务端另外要求 confirm:true）；
   * - 不内嵌 WebTools 页面/JS/CSS，也不使用浏览器 WebSerial。
   */
  import { onMount } from 'svelte';
  import { currentLocale, t, type MessageKey, type MessageParams } from '../../lib/i18n/lang.svelte';

  type UiNote = { key: MessageKey; params?: MessageParams };
  import { downloadBlob } from '../../lib/fileDownload';
  import {
    OSD_VEHICLES,
    OSD_SCREENS,
    addOsdLog,
    allSlotKeys,
    clearOsdLog,
    cloneSlots,
    configTypeLabel,
    diffSlots,
    exportParamText,
    fillMissingRanges,
    formatCurrent,
    importParamText,
    isOsdVehicle,
    metaToMap,
    newOsdSlots,
    osdFeed,
    parseProject,
    requestOsdGet,
    requestOsdMeta,
    requestOsdRead,
    requestOsdSet,
    requestOsdWrite,
    screenSlotKeys,
    serializeProject,
    sourceLabel,
    validateSlots,
    type OsdDiff,
    type OsdIssue,
    type OsdLogLine,
    type OsdParamMeta,
    type OsdSlot,
    type OsdSlotMap,
    type OsdVehicle,
    type OsdValidationResult
  } from '../osdFeed';

  let slots = $state<OsdSlotMap>(newOsdSlots());
  let vehicle = $state<OsdVehicle>('Plane');
  let screen = $state<5 | 6>(5);
  let pickerFor = $state<string | null>(null);
  let pickerIndex = $state(-1);
  let confirmOpen = $state(false);
  let confirmChecked = $state(false);
  let metaStatus = $state<UiNote>({ key: 'full.full-big-b.osd.meta.notLoaded' });
  const metaStatusText = $derived(t(metaStatus.key, metaStatus.params));
  let metaMap = $state.raw<Map<string, OsdParamMeta>>(new Map());
  let serverValidation = $state<UiNote | null>(null);
  let serverValidationOk = $state(true);
  const serverValidationText = $derived(serverValidation ? t(serverValidation.key, serverValidation.params) : '');
  let logEl: HTMLDivElement | undefined = $state();
  let jsonInput: HTMLInputElement | undefined = $state();
  let paramInput: HTMLInputElement | undefined = $state();

  interface FeedView {
    available: boolean;
    busy: boolean;
    op: '' | 'read' | 'write' | 'set';
    stage: string;
    done: number;
    total: number;
    error: string;
    warnings: string[];
    readId: string | null;
    baselineReady: boolean;
    baseline: OsdSlotMap | null;
    fcParamCount: number;
    log: OsdLogLine[];
  }

  let feed = $state<FeedView>({
    available: false,
    busy: false,
    op: '',
    stage: '',
    done: 0,
    total: 0,
    error: '',
    warnings: [],
    readId: null,
    baselineReady: false,
    baseline: null,
    fcParamCount: 0,
    log: []
  });

  // 非响应式的轮询游标 / 标记
  let seenResultSeq = 0;
  let seenStateSeq = 0;
  let seenBaselineSeq = 0;
  let seenMetaSeq = 0;
  let seenValidationSeq = 0;
  let seenLogRef: OsdLogLine[] = [];
  let metaVehicle = '';
  let editorTouched = false;
  let stateApplied = false;
  let autoFillPending = true;
  let reqSeq = 0;

  let rows: string[] = $derived(screenSlotKeys(screen));
  let issues: OsdIssue[] = $derived(validateSlots(slots, currentLocale()));
  let diff: OsdDiff[] = $derived(diffSlots(slots, feed.baseline, currentLocale()));
  let enabledCount = $derived(allSlotKeys().filter((k) => slots[k]?.enabled).length);
  let enabledOnScreen = $derived(rows.filter((k) => slots[k]?.enabled).length);
  let canRead = $derived(feed.available && !feed.busy);
  let canWrite = $derived(
    canRead && feed.readId !== null && feed.baselineReady && diff.length > 0 && issues.length === 0
  );
  let progressPct = $derived(
    feed.total > 0 ? Math.min(100, Math.round((feed.done / feed.total) * 100)) : feed.busy ? 12 : 0
  );
  let progressLabel = $derived(feed.busy ? progressTextFor(feed.stage, feed.op, feed.done, feed.total) : '');

  function progressTextFor(stage: string, op: string, done: number, total: number): string {
    if (stage === 'params') return t('full.full-big-b.osd.progress.params');
    if (stage === 'slots') return t('full.full-big-b.osd.progress.slots', { done, total });
    if (stage === 'writing') return t('full.full-big-b.osd.progress.writing', { done, total });
    if (stage === 'queued')
      return op === 'write'
        ? t('full.full-big-b.osd.progress.queuedWrite')
        : t('full.full-big-b.osd.progress.queuedRead');
    return t('full.full-big-b.osd.progress.busy');
  }

  function nextReqId(): string {
    reqSeq += 1;
    return 'osd-' + Date.now().toString(36) + '-' + reqSeq;
  }

  function touch(): void {
    editorTouched = true;
    serverValidation = null;
  }

  function switchVehicle(v: string): void {
    if (!isOsdVehicle(v) || v === vehicle) return;
    vehicle = v;
    autoFillPending = true;
    metaVehicle = '';
    metaMap = new Map();
    metaStatus = { key: 'full.full-big-b.osd.meta.loading' };
    requestOsdMeta(v, currentLocale());
    refresh();
  }

  function choicesFor(query: string): string[] {
    const q = query.trim().toUpperCase();
    const out: string[] = [];
    for (const name of metaMap.keys()) {
      if (q === '' || name.includes(q)) {
        out.push(name);
        if (out.length >= 100) break;
      }
    }
    return out;
  }

  function pickerOptions(key: string): string[] {
    const s = slots[key];
    if (!s) return [];
    return ['', ...choicesFor(s.name)];
  }

  function fillFromMeta(slot: OsdSlot, name: string): void {
    const m = metaMap.get(name);
    if (!m) return;
    const fields: Array<['min' | 'max' | 'increment', number]> = [
      ['min', 1],
      ['max', 2],
      ['increment', 3]
    ];
    for (const [field, idx] of fields) {
      const v = m[idx];
      if (slot[field] === '' && v !== null && v !== undefined && v !== '') slot[field] = v;
    }
  }

  function chooseName(key: string, name: string): void {
    const s = slots[key];
    if (!s) return;
    const base = feed.baseline?.[key];
    s.name = name;
    s.enabled = name !== '';
    s.config_type = base && base.name === name ? base.config_type : 0;
    s.source = 'Edited';
    if (name !== '') fillFromMeta(s, name);
    touch();
    pickerFor = null;
    pickerIndex = -1;
  }

  function commitTyped(key: string): void {
    const s = slots[key];
    if (!s) return;
    const name = s.name.trim().toUpperCase();
    s.name = name;
    if (name === '' && s.enabled) {
      s.enabled = false;
      s.source = 'Edited';
      touch();
      return;
    }
    if (name !== '' && s.enabled) {
      const before = s.min + '|' + s.max + '|' + s.increment;
      fillFromMeta(s, name);
      if (before !== s.min + '|' + s.max + '|' + s.increment) touch();
    }
  }

  function onNameInput(key: string, value: string): void {
    const s = slots[key];
    if (!s || !s.enabled) return;
    const upper = value.trim().toUpperCase();
    if (upper === s.name) {
      pickerFor = key;
      return;
    }
    const base = feed.baseline?.[key];
    s.name = upper;
    s.config_type = base && base.name === upper ? base.config_type : 0;
    s.source = 'Edited';
    touch();
    pickerFor = key;
    pickerIndex = -1;
  }

  function onNameKeydown(e: KeyboardEvent, key: string): void {
    if (e.key === 'Escape') {
      pickerFor = null;
      pickerIndex = -1;
      return;
    }
    if (e.key === 'ArrowDown' || e.key === 'ArrowUp') {
      e.preventDefault();
      if (pickerFor !== key) {
        pickerFor = key;
        pickerIndex = -1;
        return;
      }
      const opts = pickerOptions(key);
      if (opts.length === 0) return;
      pickerIndex = (pickerIndex + (e.key === 'ArrowDown' ? 1 : -1) + opts.length) % opts.length;
      return;
    }
    if (e.key === 'Enter' && pickerFor === key) {
      e.preventDefault();
      const opts = pickerOptions(key);
      if (pickerIndex >= 0 && opts[pickerIndex] !== undefined) chooseName(key, opts[pickerIndex]);
      else {
        pickerFor = null;
        pickerIndex = -1;
        commitTyped(key);
      }
    }
  }

  function scheduleClose(key: string): void {
    window.setTimeout(() => {
      if (pickerFor === key) {
        pickerFor = null;
        pickerIndex = -1;
        commitTyped(key);
      }
    }, 120);
  }

  function toggleEnabled(key: string, enabled: boolean): void {
    const s = slots[key];
    if (!s) return;
    s.enabled = enabled;
    s.source = 'Edited';
    touch();
    if (!enabled) {
      pickerFor = null;
      pickerIndex = -1;
    } else {
      pickerFor = null;
      pickerIndex = -1;
    }
  }

  function setField(key: string, field: 'min' | 'max' | 'increment', value: string): void {
    const s = slots[key];
    if (!s) return;
    s[field] = value;
    s.source = 'Edited';
    touch();
  }

  function download(filename: string, text: string, mime: string): void {
    downloadBlob(filename, new Blob([text], { type: mime }));
  }

  function saveJson(): void {
    download('ardupilot_osd_config.json', serializeProject(slots, vehicle), 'application/json');
    addOsdLog('success', t('full.full-big-b.osd.log.jsonSaved'));
    refresh();
  }

  function clearAll(): void {
    if (!window.confirm(t('full.full-big-b.osd.confirm.clearAll'))) return;
    slots = newOsdSlots('Cleared');
    touch();
    pickerFor = null;
    pickerIndex = -1;
    addOsdLog('info', t('full.full-big-b.osd.log.cleared'));
    refresh();
  }

  function fillMissing(): void {
    if (metaMap.size === 0) {
      addOsdLog('warning', t('full.full-big-b.osd.log.metaNotLoaded'));
      refresh();
      return;
    }
    const n = fillMissingRanges(slots, metaMap);
    if (n > 0) touch();
    addOsdLog(
      n > 0 ? 'success' : 'info',
      n > 0 ? t('full.full-big-b.osd.log.filled', { vehicle, n }) : t('full.full-big-b.osd.log.noEmptyRanges')
    );
    refresh();
  }

  function exportParam(): void {
    const r = exportParamText(slots, currentLocale());
    if (!r.ok) {
      addOsdLog('warning', r.error);
      refresh();
      return;
    }
    download('ardupilot_osd_numeric_only.param', r.text, 'text/plain');
    const count = r.text.split('\n').filter((l) => l !== '' && !l.startsWith('#')).length;
    addOsdLog('success', t('full.full-big-b.osd.log.exported', { n: count }));
    refresh();
  }

  async function onJsonFile(e: Event): Promise<void> {
    const input = e.currentTarget as HTMLInputElement;
    const file = input.files?.[0];
    if (!file) return;
    try {
      const text = await file.text();
      const r = parseProject(text, vehicle, currentLocale());
      if (!r.ok) {
        addOsdLog('warning', t('full.full-big-b.osd.log.jsonLoadFailed', { error: r.error }));
        return;
      }
      slots = cloneSlots(r.project.slots);
      touch();
      pickerFor = null;
      pickerIndex = -1;
      if (r.project.vehicle !== vehicle) {
        vehicle = r.project.vehicle;
        autoFillPending = true;
        metaVehicle = '';
        metaMap = new Map();
        metaStatus = { key: 'full.full-big-b.osd.meta.loading' };
        requestOsdMeta(vehicle, currentLocale());
      }
      addOsdLog('success', t('full.full-big-b.osd.log.jsonLoaded', { file: file.name, vehicle: r.project.vehicle }));
    } catch (err) {
      addOsdLog(
        'warning',
        t('full.full-big-b.osd.log.jsonLoadFailed', { error: err instanceof Error ? err.message : String(err) })
      );
    } finally {
      input.value = '';
      refresh();
    }
  }

  async function onParamFile(e: Event): Promise<void> {
    const input = e.currentTarget as HTMLInputElement;
    const file = input.files?.[0];
    if (!file) return;
    try {
      const text = await file.text();
      const r = importParamText(slots, text, currentLocale());
      slots = r.slots;
      touch();
      pickerFor = null;
      pickerIndex = -1;
      if (r.count > 0) {
        addOsdLog('success', t('full.full-big-b.osd.log.paramImported', { file: file.name, n: r.count }));
      } else {
        addOsdLog('warning', t('full.full-big-b.osd.log.paramNoFields', { file: file.name }));
      }
      for (const w of r.warnings) addOsdLog('warning', w);
    } catch (err) {
      addOsdLog(
        'warning',
        t('full.full-big-b.osd.log.paramLoadFailed', { error: err instanceof Error ? err.message : String(err) })
      );
    } finally {
      input.value = '';
      refresh();
    }
  }

  function validateOnServer(): void {
    if (requestOsdSet(vehicle, slots, currentLocale())) {
      addOsdLog('info', t('full.full-big-b.osd.log.validationRequested'));
    }
    refresh();
  }

  function doRead(): void {
    if (!canRead) return;
    pickerFor = null;
    pickerIndex = -1;
    requestOsdRead(nextReqId(), currentLocale());
    refresh();
  }

  function askWrite(): void {
    if (!canWrite) return;
    confirmChecked = false;
    confirmOpen = true;
  }

  function closeConfirm(): void {
    if (feed.busy) return;
    confirmOpen = false;
    confirmChecked = false;
  }

  function doWrite(): void {
    if (!feed.readId || !feed.baselineReady || !confirmChecked || issues.length > 0) return;
    if (requestOsdWrite(nextReqId(), feed.readId, slots, currentLocale())) {
      confirmOpen = false;
      confirmChecked = false;
    }
    refresh();
  }

  function diffKindLabel(kind: OsdDiff['kind']): string {
    switch (kind) {
      case 'disable':
        return t('full.full-big-b.osd.diff.disable');
      case 'assign':
        return t('full.full-big-b.osd.diff.assign');
      case 'rename':
        return t('full.full-big-b.osd.diff.rename');
      case 'type':
        return t('full.full-big-b.osd.diff.type');
      default:
        return t('full.full-big-b.osd.diff.range');
    }
  }

  function syncMeta(): void {
    const entries = osdFeed.meta[vehicle];
    if (!entries) {
      if (metaVehicle !== vehicle) {
        metaVehicle = '';
        metaMap = new Map();
        metaStatus =
          osdFeed.metaPending === vehicle
            ? { key: 'full.full-big-b.osd.meta.loading' }
            : { key: 'full.full-big-b.osd.meta.notLoaded' };
      }
      return;
    }
    if (metaVehicle === vehicle && seenMetaSeq === osdFeed.metaSeq) return;
    seenMetaSeq = osdFeed.metaSeq;
    metaVehicle = vehicle;
    metaMap = metaToMap(entries);
    metaStatus = { key: 'full.full-big-b.osd.meta.loaded', params: { vehicle, n: entries.length } };
    if (autoFillPending) {
      autoFillPending = false;
      const n = fillMissingRanges(slots, metaMap);
      if (n > 0) {
        touch();
        addOsdLog('info', t('full.full-big-b.osd.log.autoFilled', { vehicle, n }));
      }
    }
  }

  function refresh(): void {
    const f = osdFeed;
    feed.available = f.available;
    feed.busy = f.busy;
    feed.op = f.op;
    feed.stage = f.stage;
    feed.done = f.done;
    feed.total = f.total;
    feed.error = f.error;
    feed.fcParamCount = f.fcParamCount;
    if (feed.warnings !== f.warnings) feed.warnings = f.warnings;
    if (f.log !== seenLogRef) {
      seenLogRef = f.log;
      feed.log = f.log;
    }
    if (f.baselineSeq !== seenBaselineSeq) {
      seenBaselineSeq = f.baselineSeq;
      feed.baseline = f.baselineSlots;
      feed.readId = f.readId;
      feed.baselineReady = f.baselineReady;
    }
    if (f.resultSeq !== seenResultSeq) {
      seenResultSeq = f.resultSeq;
      if (f.slots) {
        slots = cloneSlots(f.slots);
        editorTouched = false;
        stateApplied = true;
        confirmOpen = false;
        confirmChecked = false;
        pickerFor = null;
        pickerIndex = -1;
        if (f.vehicle && f.vehicle !== vehicle) {
          vehicle = f.vehicle;
          autoFillPending = true;
          metaVehicle = '';
          requestOsdMeta(vehicle, currentLocale());
        }
      }
    }
    if (f.stateSeq !== seenStateSeq) {
      seenStateSeq = f.stateSeq;
      if (f.vehicle && f.vehicle !== vehicle) {
        vehicle = f.vehicle;
        autoFillPending = true;
        metaVehicle = '';
        requestOsdMeta(vehicle, currentLocale());
      }
      if (!stateApplied && !editorTouched && f.stateSlots) {
        slots = cloneSlots(f.stateSlots);
        stateApplied = true;
      }
    }
    syncMeta();
    if (f.validationSeq !== seenValidationSeq) {
      seenValidationSeq = f.validationSeq;
      const v: OsdValidationResult | null = f.validation;
      if (v) {
        serverValidationOk = v.ok;
        if (v.ok) {
          serverValidation = { key: 'full.full-big-b.osd.validation.ok' };
        } else {
          const parts = v.errors.slice(0, 3).map((e) => (e.key ? e.key + ' ' : '') + e.message);
          serverValidation = {
            key: 'full.full-big-b.osd.validation.found',
            params: {
              n: v.errors.length,
              parts: parts.join(currentLocale() === 'en' ? '; ' : '；') + (v.errors.length > 3 ? ' …' : '')
            }
          };
        }
      }
    }
  }

  function clearLog(): void {
    clearOsdLog();
    refresh();
  }

  onMount(() => {
    refresh();
    requestOsdGet();
    requestOsdMeta('Plane', currentLocale());
    const tick = window.setInterval(refresh, 150);
    // 低频询问可用性/上次快照：不依赖 App 额外把 link.status 接进 osdFeed。
    const poll = window.setInterval(() => {
      if (!osdFeed.busy) requestOsdGet();
    }, 2000);
    return () => {
      window.clearInterval(tick);
      window.clearInterval(poll);
    };
  });

  $effect(() => {
    // 日志追加后滚到底部
    void feed.log.length;
    if (logEl) logEl.scrollTop = logEl.scrollHeight;
  });
</script>

<div class="osd">
  <div class="hdr">
    <div class="title">
      <b>{t('full.full-big-b.osd.title')}</b>
      <span class="dim">{t('full.full-big-b.osd.subtitle')}</span>
    </div>
    <span class="grow"></span>
    <span class="pill" class:on={feed.available} class:off={!feed.available}>
      {feed.available ? t('full.full-big-b.osd.link.online') : t('full.full-big-b.osd.link.offline')}
    </span>
  </div>

  {#if feed.error}
    <div class="banner err" role="alert"><b>{t('full.full-big-b.osd.errorPrefix')}</b>{feed.error}</div>
  {/if}
  {#if issues.length > 0}
    <div class="banner warn" role="status">
      {t('full.full-big-b.osd.issues.prefix', { n: issues.length })}
      {#each issues.slice(0, 3) as it (it.key + ':' + it.field + ':' + it.message)}
        <span class="issue">{it.key} {it.message}</span>
      {/each}
    </div>
  {/if}
  {#if serverValidation}
    <div class="banner" class:err={!serverValidationOk} class:ok={serverValidationOk} role="status">
      {serverValidationText}
    </div>
  {/if}

  <div class="bar">
    <label class="lbl">
      {t('full.full-big-b.osd.vehicle.label')}
      <select
        value={vehicle}
        onchange={(e) => switchVehicle(e.currentTarget.value)}
        title={t('full.full-big-b.osd.vehicle.title')}
      >
        {#each OSD_VEHICLES as v (v)}
          <option value={v}>{v}</option>
        {/each}
      </select>
    </label>
    <span class="dim small" title={t('full.full-big-b.osd.vehicle.hint')}>{metaStatusText}</span>
    <span class="grow"></span>
    <button
      onclick={doRead}
      disabled={!canRead}
      title={feed.available ? t('full.full-big-b.osd.read.titleReady') : t('full.full-big-b.osd.read.titleUnavailable')}
    >
      {t('full.full-big-b.osd.read.label')}
    </button>
    <button
      class="primary"
      onclick={askWrite}
      disabled={!canWrite}
      title={!feed.readId
        ? t('full.full-big-b.osd.write.titleNeedRead')
        : diff.length === 0
          ? t('full.full-big-b.osd.write.titleNoDiff')
          : issues.length > 0
            ? t('full.full-big-b.osd.write.titleFixIssues')
            : t('full.full-big-b.osd.write.titleReady')}
    >
      {t('full.full-big-b.osd.write.label')}{#if diff.length > 0}{t('full.full-big-b.osd.write.count', {
          n: diff.length
        })}{/if}
    </button>
  </div>

  <div class="bar">
    <button onclick={() => jsonInput?.click()} title={t('full.full-big-b.osd.loadJson.title')}>
      {t('full.full-big-b.osd.loadJson.label')}
    </button>
    <button onclick={saveJson} title={t('full.full-big-b.osd.saveJson.title')}>
      {t('full.full-big-b.osd.saveJson.label')}
    </button>
    <button onclick={() => paramInput?.click()} title={t('full.full-big-b.osd.loadParam.title')}>
      {t('full.full-big-b.osd.loadParam.label')}
    </button>
    <button onclick={exportParam} title={t('full.full-big-b.osd.exportParam.title')}>
      {t('full.full-big-b.osd.exportParam.label')}
    </button>
    <button onclick={fillMissing} title={t('full.full-big-b.osd.fill.title')}>
      {t('full.full-big-b.osd.fill.label')}
    </button>
    <button onclick={validateOnServer} title={t('full.full-big-b.osd.validate.title')}>
      {t('full.full-big-b.osd.validate.label')}
    </button>
    <button class="danger" onclick={clearAll} title={t('full.full-big-b.osd.clear.title')}>
      {t('full.full-big-b.osd.clear.label')}
    </button>
    <span class="grow"></span>
    <span class="dim small">
      {#if feed.busy}
        {progressLabel}
      {:else if feed.readId}
        {t('full.full-big-b.osd.status.baseline', { readId: feed.readId, n: feed.fcParamCount })}
      {:else}
        {t('full.full-big-b.osd.status.noBaseline')}
      {/if}
    </span>
  </div>

  {#if feed.busy}
    <div class="progress" role="status" aria-live="polite">
      <div class="ptrack"><div class="pfill" style={'width:' + progressPct + '%'}></div></div>
      <span class="dim small">{progressLabel}</span>
    </div>
  {/if}

  <div class="tabs" role="tablist" aria-label={t('full.full-big-b.osd.title')}>
    {#each OSD_SCREENS as s (s)}
      <button
        class="tab"
        class:active={screen === s}
        role="tab"
        aria-selected={screen === s}
        onclick={() => {
          screen = s;
          pickerFor = null;
          pickerIndex = -1;
        }}
      >
        {t('full.full-big-b.osd.tab.label', { n: s })}
      </button>
    {/each}
    <span class="grow"></span>
    <span class="dim small">
      {t('full.full-big-b.osd.tab.summary', { enabled: enabledCount, onScreen: enabledOnScreen })}
    </span>
  </div>

  <div class="tablewrap">
    <table>
      <thead>
        <tr>
          <th class="colnum">{t('full.full-big-b.osd.col.slot')}</th>
          <th>{t('full.full-big-b.osd.col.name')} <small>{t('full.full-big-b.osd.col.nameHint')}</small></th>
          <th class="colcur">{t('full.full-big-b.osd.col.current')}</th>
          <th class="colrng">Min</th>
          <th class="colrng">Max</th>
          <th class="colrng">{t('full.full-big-b.osd.col.step')}</th>
          <th class="colsrc">{t('full.full-big-b.osd.col.source')}</th>
        </tr>
      </thead>
      <tbody>
        {#each rows as key (key)}
          {@const slot = slots[key] as OsdSlot}
          {@const idx = Number(key.split(':')[1])}
          <tr class:disabled={!slot.enabled}>
            <td class="colnum">
              <b>{idx}</b>
              <input
                type="checkbox"
                checked={slot.enabled}
                title={t('full.full-big-b.osd.row.enabledTitle')}
                aria-label={t('full.full-big-b.osd.row.enabledAria', { screen, idx })}
                onchange={(e) => toggleEnabled(key, e.currentTarget.checked)}
              />
            </td>
            <td class="namecell">
              <div class="pickerwrap">
                <input
                  class="name"
                  type="text"
                  value={slot.name}
                  placeholder={t('full.full-big-b.osd.row.blank')}
                  autocomplete="off"
                  spellcheck="false"
                  disabled={!slot.enabled}
                  role="combobox"
                  aria-autocomplete="list"
                  aria-controls={'osd-menu-' + key}
                  aria-expanded={pickerFor === key}
                  aria-label={t('full.full-big-b.osd.row.nameAria', { screen, idx })}
                  oninput={(e) => onNameInput(key, e.currentTarget.value)}
                  onfocus={() => {
                    if (slot.enabled) {
                      pickerFor = key;
                      pickerIndex = -1;
                    }
                  }}
                  onblur={() => scheduleClose(key)}
                  onkeydown={(e) => onNameKeydown(e, key)}
                />
                <button
                  type="button"
                  class="arrow"
                  title={t('full.full-big-b.osd.row.browseTitle')}
                  aria-label={t('full.full-big-b.osd.row.showPickerAria')}
                  disabled={!slot.enabled}
                  onmousedown={(e) => e.preventDefault()}
                  onclick={() => {
                    if (pickerFor === key) {
                      pickerFor = null;
                      pickerIndex = -1;
                    } else {
                      pickerFor = key;
                      pickerIndex = -1;
                    }
                  }}
                >
                  ▾
                </button>
                {#if pickerFor === key}
                  <div
                    class="menu"
                    id={'osd-menu-' + key}
                    role="listbox"
                    aria-label={t('full.full-big-b.osd.row.pickerAria')}
                  >
                    <button
                      type="button"
                      class="pick"
                      class:highlight={pickerIndex === 0}
                      role="option"
                      aria-selected={pickerIndex === 0}
                      onmousedown={(e) => e.preventDefault()}
                      onclick={() => chooseName(key, '')}
                    >
                      {t('full.full-big-b.osd.row.blank')}
                    </button>
                    {#each choicesFor(slot.name) as nm, i (nm)}
                      <button
                        type="button"
                        class="pick"
                        class:highlight={pickerIndex === i + 1}
                        role="option"
                        aria-selected={pickerIndex === i + 1}
                        onmousedown={(e) => e.preventDefault()}
                        onclick={() => chooseName(key, nm)}
                      >
                        {nm}
                      </button>
                    {/each}
                    {#if metaMap.size === 0}
                      <div class="pickempty">{t('full.full-big-b.osd.picker.metaNotLoaded')}</div>
                    {:else if choicesFor(slot.name).length === 0}
                      <div class="pickempty">{t('full.full-big-b.osd.picker.noMatch')}</div>
                    {/if}
                  </div>
                {/if}
              </div>
            </td>
            <td
              class="colcur"
              title={slot.name
                ? t('full.full-big-b.osd.row.currentTitle', { name: slot.name })
                : t('full.full-big-b.osd.row.unassigned')}
            >
              {formatCurrent(slot.current)}
            </td>
            <td class="colrng">
              <input
                class="numinput"
                type="text"
                inputmode="decimal"
                value={slot.min}
                disabled={!slot.enabled}
                aria-label={t('full.full-big-b.osd.row.minAria', { screen, idx })}
                title={t('full.full-big-b.osd.row.minTitle')}
                oninput={(e) => setField(key, 'min', e.currentTarget.value)}
              />
            </td>
            <td class="colrng">
              <input
                class="numinput"
                type="text"
                inputmode="decimal"
                value={slot.max}
                disabled={!slot.enabled}
                aria-label={t('full.full-big-b.osd.row.maxAria', { screen, idx })}
                title={t('full.full-big-b.osd.row.maxTitle')}
                oninput={(e) => setField(key, 'max', e.currentTarget.value)}
              />
            </td>
            <td class="colrng">
              <input
                class="numinput"
                type="text"
                inputmode="decimal"
                value={slot.increment}
                disabled={!slot.enabled}
                aria-label={t('full.full-big-b.osd.row.stepAria', { screen, idx })}
                title={t('full.full-big-b.osd.row.stepTitle')}
                oninput={(e) => setField(key, 'increment', e.currentTarget.value)}
              />
            </td>
            <td class="colsrc">
              <span class="src">{sourceLabel(slot.source, currentLocale())}</span>
              {#if slot.en_unknown}<span class="badge warnbadge" title={t('full.full-big-b.osd.row.enUnknownTitle')}>
                  {t('full.full-big-b.osd.row.enUnknown')}
                </span>{/if}
              {#if Number(slot.config_type || 0) !== 0}
                <span class="badge" title={t('full.full-big-b.osd.row.configTypeTitle')}>
                  {configTypeLabel(Number(slot.config_type || 0), currentLocale())}
                </span>
              {/if}
              {#if !slot.enabled}<span class="dim">{t('full.full-big-b.osd.row.disabled')}</span>{/if}
            </td>
          </tr>
        {/each}
      </tbody>
    </table>
  </div>

  <div class="note">
    {t('full.full-big-b.osd.note.read')}<strong>{t('full.full-big-b.osd.note.writeBaseline')}</strong>{t(
      'full.full-big-b.osd.note.after'
    )}
    <strong>{t('full.full-big-b.osd.note.noAutoWrite')}</strong>{t('full.full-big-b.osd.note.after2')}
    {t('full.full-big-b.osd.note.types')}
  </div>

  <div class="logbox">
    <div class="loghdr">
      <b>{t('full.full-big-b.osd.log.title')}</b>
      <span class="grow"></span>
      <button class="mini" onclick={clearLog}>{t('full.full-big-b.osd.log.clear')}</button>
    </div>
    <div class="log" bind:this={logEl} role="log" aria-live="polite">
      {#each feed.log as line, i (line.t + '-' + i)}
        <div class={'logline ' + line.kind}>
          <span class="t">[{new Date(line.t).toLocaleTimeString()}]</span>
          {line.text}
        </div>
      {:else}
        <div class="dim">{t('full.full-big-b.osd.log.empty')}</div>
      {/each}
    </div>
  </div>

  {#if confirmOpen}
    <div
      class="modal-back"
      role="presentation"
      onclick={(e) => {
        if (e.target === e.currentTarget) closeConfirm();
      }}
    >
      <div class="modal" role="dialog" aria-modal="true" aria-label={t('full.full-big-b.osd.confirm.aria')}>
        <h3>{t('full.full-big-b.osd.confirm.title', { n: diff.length })}</h3>
        <p class="modalwarn">
          {t('full.full-big-b.osd.confirm.warn')}<strong>{t('full.full-big-b.osd.confirm.disarmed')}</strong>{t(
            'full.full-big-b.osd.confirm.warn2'
          )}
        </p>
        {#if feed.error}<div class="banner err" role="alert">{feed.error}</div>{/if}
        {#if issues.length > 0}
          <div class="banner warn" role="status">
            {t('full.full-big-b.osd.confirm.fixIssues', { n: issues.length })}
          </div>
        {/if}
        <div class="diffwrap">
          <table>
            <thead>
              <tr>
                <th>{t('full.full-big-b.osd.col.slot')}</th><th>{t('full.full-big-b.osd.confirm.change')}</th><th>
                  {t('full.full-big-b.osd.confirm.baseline')}
                </th><th>{t('full.full-big-b.osd.confirm.writeValue')}</th>
              </tr>
            </thead>
            <tbody>
              {#each diff as d (d.key)}
                <tr>
                  <td><b>{d.key}</b></td>
                  <td><span class="badge" class:badge-disable={d.kind === 'disable'}>{diffKindLabel(d.kind)}</span></td>
                  <td>{d.before}</td>
                  <td class="after">{d.after}</td>
                </tr>
              {/each}
            </tbody>
          </table>
        </div>
        <div class="modalmeta dim small">
          {t('full.full-big-b.osd.confirm.meta', {
            readId: feed.readId ?? '—',
            slots: Object.keys(feed.baseline ?? {}).length,
            params: feed.fcParamCount
          })}
        </div>
        <label class="check">
          <input type="checkbox" bind:checked={confirmChecked} />
          {t('full.full-big-b.osd.confirm.checked')}
        </label>
        <div class="modalfoot">
          <button onclick={closeConfirm} disabled={feed.busy}>{t('full.full-big-b.osd.confirm.cancel')}</button>
          <button
            class="primary"
            disabled={!confirmChecked || feed.busy || issues.length > 0 || diff.length === 0}
            onclick={doWrite}
          >
            {feed.busy
              ? t('full.full-big-b.osd.confirm.writing')
              : t('full.full-big-b.osd.confirm.write', { n: diff.length })}
          </button>
        </div>
      </div>
    </div>
  {/if}

  <input bind:this={jsonInput} type="file" accept=".json,application/json" hidden onchange={onJsonFile} />
  <input bind:this={paramInput} type="file" accept=".param,.parm,.txt,text/plain" hidden onchange={onParamFile} />
</div>

<style>
  .osd {
    position: relative;
    height: 100%;
    overflow: auto;
    padding: 8px;
    font-size: 12px;
    display: flex;
    flex-direction: column;
    gap: 6px;
    color: #cfe3f5;
    box-sizing: border-box;
  }
  .hdr {
    display: flex;
    align-items: center;
    gap: 8px;
    flex-wrap: wrap;
  }
  .title {
    display: flex;
    align-items: baseline;
    gap: 8px;
    flex-wrap: wrap;
  }
  .title b {
    font-size: 13px;
  }
  .grow {
    flex: 1;
  }
  .dim {
    color: #7f97a9;
    font-size: 11px;
  }
  .small {
    font-size: 11px;
  }
  .pill {
    font-size: 11px;
    padding: 1px 8px;
    border-radius: 999px;
    border: 1px solid #1b2a36;
    white-space: nowrap;
  }
  .pill.on {
    color: #35d07f;
    border-color: #1f6b48;
    background: #0d241a;
  }
  .pill.off {
    color: #d8b46a;
    border-color: #5a4520;
    background: #241c0d;
  }
  .bar {
    display: flex;
    align-items: center;
    gap: 6px;
    flex-wrap: wrap;
  }
  .lbl {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    color: #9fb5c7;
  }
  select,
  button,
  input {
    font: inherit;
    font-size: 11px;
  }
  select {
    background: #0b131a;
    color: #cfe3f5;
    border: 1px solid #1b2a36;
    border-radius: 3px;
    padding: 2px 4px;
  }
  button {
    color: #cfe3f5;
    background: #0d1720;
    border: 1px solid #1b2a36;
    border-radius: 3px;
    padding: 3px 9px;
    cursor: pointer;
    white-space: nowrap;
  }
  button:hover:not(:disabled) {
    border-color: #35d07f;
    color: #e8f7ef;
  }
  button:disabled {
    opacity: 0.4;
    cursor: not-allowed;
  }
  button.primary {
    background: #123a27;
    border-color: #1f7a52;
    color: #dcffec;
  }
  button.primary:hover:not(:disabled) {
    background: #175234;
  }
  button.danger {
    color: #ff9c9c;
    border-color: #4a1d1d;
    background: #1d1010;
  }
  button.danger:hover:not(:disabled) {
    border-color: #ff6b6b;
  }
  .banner {
    font-size: 11px;
    border: 1px solid #1b2a36;
    border-radius: 3px;
    padding: 4px 8px;
    line-height: 1.5;
    background: #0d1720;
  }
  .banner.err {
    color: #ff9c9c;
    background: #2a1414;
    border-color: #4a1d1d;
  }
  .banner.warn {
    color: #ffd08a;
    background: #2a2110;
    border-color: #5a4520;
  }
  .banner.ok {
    color: #8fe8b6;
    background: #0d241a;
    border-color: #1f6b48;
  }
  .issue {
    display: inline-block;
    margin-left: 8px;
  }
  .progress {
    display: flex;
    align-items: center;
    gap: 8px;
  }
  .ptrack {
    flex: 1;
    height: 5px;
    background: #0b131a;
    border: 1px solid #16222d;
    border-radius: 3px;
    overflow: hidden;
  }
  .pfill {
    height: 100%;
    background: #35d07f;
    transition: width 0.2s linear;
  }
  .tabs {
    display: flex;
    align-items: center;
    gap: 4px;
    border-bottom: 1px solid #16222d;
    padding-bottom: 2px;
  }
  .tab {
    border-radius: 3px 3px 0 0;
    background: transparent;
    border-color: transparent;
    border-bottom: none;
    color: #8ea4b5;
  }
  .tab.active {
    color: #35d07f;
    border-color: #1b2a36;
    background: #0d1720;
  }
  .tablewrap {
    overflow-x: auto;
    border: 1px solid #16222d;
    border-radius: 4px;
    background: #0a1219;
  }
  table {
    width: 100%;
    border-collapse: collapse;
    min-width: 760px;
  }
  th {
    text-align: left;
    font-weight: 500;
    color: #8ea4b5;
    font-size: 11px;
    padding: 5px 6px;
    border-bottom: 1px solid #16222d;
    background: #0c151d;
    white-space: nowrap;
  }
  td {
    padding: 4px 6px;
    border-bottom: 1px solid #101b24;
    vertical-align: middle;
  }
  tr:last-child td {
    border-bottom: none;
  }
  tr.disabled td {
    background: #0a1117;
  }
  tr.disabled .namecell,
  tr.disabled .colrng input,
  tr.disabled .colcur {
    opacity: 0.55;
  }
  .colnum {
    width: 42px;
    text-align: center;
    white-space: nowrap;
  }
  .colnum input[type='checkbox'] {
    margin-top: 2px;
  }
  .colcur {
    width: 72px;
    text-align: right;
    color: #a9d7ff;
    font-family: ui-monospace, monospace;
    white-space: nowrap;
  }
  .colrng {
    width: 76px;
  }
  .colsrc {
    min-width: 130px;
    font-size: 11px;
    white-space: nowrap;
  }
  .namecell {
    min-width: 220px;
  }
  .pickerwrap {
    position: relative;
    display: flex;
    align-items: center;
    gap: 2px;
  }
  input.name,
  input.numinput {
    background: #0b131a;
    color: #cfe3f5;
    border: 1px solid #1b2a36;
    border-radius: 3px;
    padding: 3px 5px;
    width: 100%;
    box-sizing: border-box;
    font-family: ui-monospace, monospace;
  }
  input.name:focus,
  input.numinput:focus {
    outline: none;
    border-color: #35d07f;
  }
  input:disabled {
    opacity: 0.55;
  }
  button.arrow {
    padding: 2px 6px;
    line-height: 1;
  }
  .menu {
    position: absolute;
    top: 100%;
    left: 0;
    z-index: 30;
    margin-top: 2px;
    width: 100%;
    min-width: 240px;
    max-height: 230px;
    overflow: auto;
    background: #0c1620;
    border: 1px solid #24405a;
    border-radius: 4px;
    box-shadow: 0 8px 22px rgba(0, 0, 0, 0.55);
    display: flex;
    flex-direction: column;
    padding: 2px;
  }
  .pick {
    text-align: left;
    border: none;
    border-radius: 2px;
    background: transparent;
    color: #cfe3f5;
    padding: 4px 6px;
    font-family: ui-monospace, monospace;
    font-size: 11px;
  }
  .pick:hover,
  .pick.highlight {
    background: #17324a;
    color: #e8f7ef;
  }
  .pickempty {
    padding: 6px;
    color: #7f97a9;
    font-size: 11px;
  }
  .src {
    color: #9fb5c7;
  }
  .badge {
    display: inline-block;
    margin-left: 4px;
    padding: 0 5px;
    border-radius: 3px;
    border: 1px solid #24405a;
    color: #a9d7ff;
    background: #0d1c29;
    font-size: 10px;
    white-space: nowrap;
  }
  .warnbadge {
    color: #ffd08a;
    border-color: #5a4520;
    background: #241c0d;
  }
  .badge-disable {
    color: #ffb3b3;
    border-color: #5a2a2a;
    background: #241010;
  }
  .note {
    font-size: 11px;
    line-height: 1.6;
    color: #8ea4b5;
    background: #0b131a;
    border: 1px solid #16222d;
    border-radius: 4px;
    padding: 5px 8px;
  }
  .logbox {
    border: 1px solid #16222d;
    border-radius: 4px;
    background: #0a1219;
    display: flex;
    flex-direction: column;
    min-height: 96px;
  }
  .loghdr {
    display: flex;
    align-items: center;
    gap: 6px;
    padding: 4px 8px;
    border-bottom: 1px solid #16222d;
  }
  button.mini {
    padding: 1px 7px;
    font-size: 10px;
  }
  .log {
    height: 108px;
    overflow: auto;
    padding: 4px 8px;
    font-family: ui-monospace, monospace;
    font-size: 11px;
    line-height: 1.55;
  }
  .logline {
    color: #b6c8d8;
    white-space: pre-wrap;
    word-break: break-word;
  }
  .logline .t {
    color: #5d7486;
  }
  .logline.success {
    color: #8fe8b6;
  }
  .logline.warning {
    color: #ffd08a;
  }
  .modal-back {
    position: fixed;
    inset: 0;
    z-index: 100;
    background: rgba(2, 6, 10, 0.72);
    display: flex;
    align-items: center;
    justify-content: center;
    padding: 16px;
  }
  .modal {
    width: min(760px, 96vw);
    max-height: 88vh;
    overflow: auto;
    background: #0c1620;
    border: 1px solid #24405a;
    border-radius: 6px;
    box-shadow: 0 18px 50px rgba(0, 0, 0, 0.65);
    padding: 12px 14px;
    display: flex;
    flex-direction: column;
    gap: 8px;
  }
  .modal h3 {
    margin: 0;
    font-size: 13px;
    color: #e8f7ef;
  }
  .modalwarn {
    margin: 0;
    font-size: 11px;
    line-height: 1.6;
    color: #ffd08a;
    background: #2a2110;
    border: 1px solid #5a4520;
    border-radius: 3px;
    padding: 5px 8px;
  }
  .diffwrap {
    border: 1px solid #16222d;
    border-radius: 4px;
    overflow: auto;
    max-height: 38vh;
    background: #0a1219;
  }
  .diffwrap table {
    min-width: 560px;
  }
  .diffwrap td {
    font-size: 11px;
    vertical-align: top;
  }
  .diffwrap td.after {
    color: #8fe8b6;
  }
  .modalmeta {
    font-size: 11px;
  }
  .check {
    display: flex;
    align-items: center;
    gap: 6px;
    font-size: 11px;
    color: #cfe3f5;
  }
  .modalfoot {
    display: flex;
    justify-content: flex-end;
    gap: 6px;
    margin-top: 2px;
  }
  @media (max-width: 700px) {
    .colsrc {
      min-width: 90px;
    }
    .namecell {
      min-width: 160px;
    }
  }
</style>
