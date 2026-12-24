<script lang="ts">
  /**
   * 日志分析面板（proto/log.md v2）。
   *
   * 四个入口汇在这一个面板里：
   *   1. **机载**：从飞控下载日志（LOG_REQUEST_LIST / LOG_REQUEST_DATA），进度条 + 取消；
   *   2. **文件**：本机日志目录里的文件（打开 / 排序 / 分组 / 批量删除）；
   *   3. **导入**：把用户随便哪个目录里的 .bin/.ulg/.tlog 传进日志目录（POST /logs/import）；
   *   4. **分析**：飞行概要（时长/高度/速度/里程/模式/检查/事件），三种格式统一。
   *
   * 曲线绘制在 render/logPlot.ts（独立于实时 Plot 面板）。
   *
   * 注意 truncated_tail：末尾掉电截断是**正常现象**（PITFALLS A8），这里显示成一条中性提示，
   * 不报错、不变红——把它当错误会让人以为日志文件坏了。
   */
  import { onMount, untrack } from 'svelte';
  import { SvelteSet } from 'svelte/reactivity';
  import { createLogPlot, type LogPlotHandle, type LogPlotStats } from '../../render/logPlot';
  import { registerPanelFps } from '../fpsBus';
  import type { PanelProps } from '../registry';
  import {
    ANALYSIS_TOOLS,
    ANALYSIS_BY_ID,
    ANALYSIS_PLANNED_COUNT,
    ANALYSIS_READY_COUNT,
    analysisCategoryLabel,
    analysisStatus,
    buildAnalysisGroups,
    localizeAnalysisTool,
    statusLabel,
    toolsForLogKind,
    logKindLabel
  } from '../analysisCatalog';
  import AnalysisToolView from './analysis/AnalysisToolView.svelte';
  import Px4ReviewView from './analysis/Px4ReviewView.svelte';
  import LogMeasure from './LogMeasure.svelte';
  import LogReview from './LogReview.svelte';
  import { reviewTimeline } from '../reviewTimeline';
  import LogEventFilter, { matchesLogEvent, type EventFilter } from './LogEventFilter.svelte';
  import { setAnalysisFullRange, setAnalysisWindow, syncAnalysisWindowLog } from '../analysisWindow.svelte.ts';
  import {
    remoteLogList,
    type RemoteLogOrder,
    buildCatalog,
    entriesForFirmware,
    kindLabel as catalogKindLabel,
    loadHiddenKeys,
    saveHiddenKeys,
    visibleEntries,
    type CatalogEntry
  } from '../logCatalog';
  import type { LogSeries } from '../logFeed';
  import {
    addSeriesGroup,
    cancelRemoteDownload,
    clearLogEventFocus,
    closeLog,
    defaultFields,
    formatBytes,
    focusLogEvent,
    importFile,
    invalidateCleanPreview,
    logState,
    openFile,
    openQgcLog,
    removeGroup,
    requestAnalysis,
    requestClean,
    requestDelete,
    requestList,
    requestQgcDelete,
    requestQgcList,
    requestRemoteDownload,
    requestRemoteErase,
    requestRemoteList,
    renameLog,
    requestSeries,
    restoreView,
    setActiveFields,
    setActiveGroup,
    requestViewport,
    seriesKeepView,
    setPointsBudget,
    setCursor,
    setMapLinked
  } from '../logFeed';
  import { filesDownloadUrl } from '../filesFeed';
  import { t, currentLocale } from '../../lib/i18n/lang.svelte';
  import { translate, type MessageKey, type MessageParams } from '../../lib/i18n/translate';

  type UiNote = { key: MessageKey; params?: MessageParams };
  type Note = string | UiNote;
  function noteText(n: Note | null | undefined): string {
    if (n == null || n === '') return '';
    return typeof n === 'string' ? n : translate(currentLocale(), n.key, n.params);
  }

  let { panelId, config, updateConfig }: PanelProps = $props();
  let el: HTMLCanvasElement | undefined = $state();
  let measurement = $state<LogMeasure>();
  let plot: LogPlotHandle | null = null;

  /** 侧栏页签：机载下载 / 本机文件 / 消息列表 / 参数变化 / 分析工具 */
  let tab = $state<'remote' | 'files' | 'msgs' | 'params' | 'analysis'>('files');
  /** 分析工具：当前工具（记在 panel config 里）+ 侧栏筛选 */
  // 只取初值（之后由 pickAnalysisTool 写回 config）；untrack 明确告诉编译器这是有意的。
  let analysisTool = $state<string>(
    untrack(() =>
      typeof config.analysisTool === 'string' && ANALYSIS_BY_ID[config.analysisTool] ? config.analysisTool : 'magfit'
    )
  );
  let analysisSearch = $state('');
  /** 上次使用的 AP 工具（非 px4_review）：ulog→dataflash 切回时回退到它；默认 magfit。 */
  let lastApTool = untrack(() => (analysisTool !== 'px4_review' ? analysisTool : 'magfit'));
  /**
   * 文件页按固件分为两个列表：ArduPilot 日志 / PX4 日志。分类只按服务端按文件内容魔数
   * 嗅探出的 kind（不看扩展名/来源）；合并本机日志目录与 QGroundControl/Logs。
   *
   * 初始页签：preset config.firmware 优先；兼容旧预设 config.fileSource==='qgc' → px4；
   * 否则 localStorage rgcs.logFirmware（ap/px4），默认 px4。
   */
  type FirmwareTab = 'ap' | 'px4';
  function initialFirmware(): FirmwareTab {
    if (config.firmware === 'px4') return 'px4';
    if (config.firmware === 'ap') return 'ap';
    if (config.fileSource === 'qgc') return 'px4';
    try {
      const v = localStorage.getItem('rgcs.logFirmware');
      if (v === 'ap' || v === 'px4') return v;
    } catch {
      /* 隐私模式 / 存储不可用 */
    }
    return 'px4';
  }
  let firmware = $state<FirmwareTab>(initialFirmware());
  function persistFirmware(fw: FirmwareTab): void {
    try {
      localStorage.setItem('rgcs.logFirmware', fw);
    } catch {
      /* 隐私模式 / 存储不可用 */
    }
  }
  function setFirmware(fw: FirmwareTab): void {
    if (firmware === fw) return;
    firmware = fw;
    picked.clear();
    removeOpen = false;
    persistFirmware(fw);
  }
  /** 文件页（或 Px4ReviewView 下拉）点击打开后，等 log.opened 到达时自动显示匹配分析。 */
  let pendingAutoAnalysis = false;
  /** logState.qgc 的本地镜像（logState 是普通对象，refresh 每 200 ms 同步一次）。 */
  interface QgcSnapshot {
    loading: boolean;
    loaded: boolean;
    available: boolean;
    directory: string;
    entries: { name: string; size: number; mtime: number; kind: string }[];
    error: string;
  }
  let qgc = $state<QgcSnapshot>({
    loading: false,
    loaded: false,
    available: false,
    directory: '',
    entries: [],
    error: ''
  });

  function pickAnalysisTool(id: string): void {
    listOpen = false;
    if (id !== 'px4_review') lastApTool = id;
    analysisTool = id;
    updateConfig?.({ analysisTool: id });
  }

  /** 侧栏切到「工具」：关掉飞行概要（否则两套主区状态打架）；给个「去选文件」的入口。 */
  function openAnalysisTab(): void {
    tab = 'analysis';
    showAnalysis = false;
  }
  /** 参数页签的搜索框与「只看改过的」开关 */
  let paramFilter = $state('');
  let onlyChanged = $state(false);
  /** 主区域是否显示分析（否则显示曲线） */
  let listOpen = $state(false);
  let fieldsOpen = $state(false);
  let showAnalysis = $state(false);
  let eventFilter = $state<EventFilter>({ query: '', severity: '' });
  const filteredEvents = $derived.by(() =>
    (snap.analysis?.events ?? []).filter((event) => matchesLogEvent(event.level, event.text, eventFilter))
  );

  /**
   * 文件排序。
   *
   * 为什么需要：日志目录跑久了会有几十上百个文件，
   * 默认顺序是后端 readdir 的原始顺序（不保证），
   * 找"最近那次飞行"或"最大的那个"都要翻。
   */
  let sortBy = $state<'mtime' | 'size' | 'name'>('mtime');

  /**
   * 勾选的目录条目 key 集合（source:name）。**必须用 SvelteSet**（$state(new Set()) 不触发更新）。
   * 仅从列表移除靠 hiddenKeys 持久化；同时删除磁盘文件是不可逆的，所以先选再弹层二选一。
   */
  const picked = new SvelteSet<string>();
  /** 「仅从列表移除」的 hiddenKey 集合（localStorage rgcs.logHidden.v1 持久化）。 */
  const hiddenKeys = new SvelteSet<string>(loadHiddenKeys());
  /** 「移除…」弹层是否展开（仅从列表移除 / 同时删除磁盘文件）。 */
  let removeOpen = $state(false);
  /** 列表操作后的短暂提示（已从列表移除 N 条 / 已恢复显示 / 已请求删除…）。 */
  let listNote = $state<Note>('');
  let listNoteTimer = 0;
  let listNoteToken = 0;
  function flashListNote(text: Note): void {
    listNote = text;
    const token = ++listNoteToken;
    window.clearTimeout(listNoteTimer);
    listNoteTimer = window.setTimeout(() => {
      if (listNoteToken === token) listNote = '';
    }, 8000);
  }
  function togglePick(key: string): void {
    if (picked.has(key)) picked.delete(key);
    else picked.add(key);
  }

  /** 按保留天数清理的弹层。输入框保留原始字符串，避免空值被 Number('') 当成 0 */
  let cleanOpen = $state(false);
  let cleanDays = $state('30');
  /** 等待二次确认的机载日志编号（-1 = 没有）。机载删除不可撤销。 */
  let confirmEraseId = $state(-1);
  /** 正在导入文件（大文件传输要几秒，按钮要转） */
  let importing = $state(false);
  /** 隐藏的 file input */
  let fileEl: HTMLInputElement | undefined = $state();

  /** 文件列表筛选：时间窗口（0=全部 / N 天）与最小体积（字节，0=全部） */
  let filterDays = $state(0);
  let filterSize = $state(0);
  /** 拖拽导入：进入文件区域的拖动深度（子元素 enter/leave 会成对触发，用计数避免闪烁） */
  let dragDepth = 0;
  let dragging = $state(false);
  /** 重命名（仅本机日志目录、单条选中且未打开时可用） */
  let renameOpen = $state(false);
  let renameFrom = $state('');
  let renameDraft = $state('');
  let renameError = $state<Note>('');
  let lastRenamedSeen = '';

  /** 保留天数输入：只接受 1–3650 的整数（纯数字校验，空白/小数/越界返回 null） */
  function parseCleanDays(raw: string): number | null {
    const s = raw.trim();
    if (s === '') return null;
    const n = Number(s);
    return Number.isInteger(n) && n >= 1 && n <= 3650 ? n : null;
  }

  /** 输入框变化：旧预览（含在途 dry-run）立即失效，必须按新天数重新预览 */
  function onCleanDaysInput(raw: string): void {
    cleanDays = raw;
    invalidateCleanPreview();
    refresh();
  }

  /** 打开清理弹层时先做一次 dry-run：先看清要删什么，再让用户确认。 */
  function openClean(): void {
    cleanOpen = true;
    requestClean(parseCleanDays(cleanDays) ?? Number.NaN, true);
    refresh();
  }

  function previewClean(): void {
    const days = parseCleanDays(cleanDays);
    if (days === null) return;
    requestClean(days, true);
    refresh();
  }

  function doClean(): void {
    // 只清理「已经预览过的那个天数」：防呆护栏，不读输入框的即时值
    if (!cleanReady) return;
    requestClean(snap.clean.days, false);
    // 不关闭弹层：结果（成功/失败/部分失败）要在弹层里看清楚
    refresh();
  }

  async function onPickFile(e: Event): Promise<void> {
    const inp = e.currentTarget as HTMLInputElement;
    const files = Array.from(inp.files ?? []);
    // 清掉 value：否则再选同一个文件不会触发 change（用户会以为"点了没反应"）
    inp.value = '';
    await importFiles(files);
  }

  /** 导入一个或多个日志文件（文件选择与拖拽导入共用）；导入后自动打开最后一个并匹配分析。 */
  async function importFiles(files: File[]): Promise<void> {
    if (files.length === 0) return;
    importing = true;
    listNote = '';
    const okFiles: File[] = [];
    for (const f of files) {
      if (await importFile(f)) okFiles.push(f);
    }
    importing = false;
    if (okFiles.length > 0) {
      // 导入成功 = 文件已复制进本机日志目录；刷新列表、自动打开并按内容识别固件/匹配分析。
      requestList();
      requestQgcList();
      openCatalogEntry({ source: 'app', name: okFiles[okFiles.length - 1]!.name });
      flashListNote({ key: 'full.full-big-a.log.listNote.imported', params: { count: okFiles.length } });
    }
    // 失败：logState.error 保留显示（顶部 note err）；成功路径由 refresh 检测到新 path 后自动消费 flag。
    refresh();
  }

  function onDragEnter(e: DragEvent): void {
    if (!e.dataTransfer?.types.includes('Files')) return;
    e.preventDefault();
    dragDepth += 1;
    dragging = true;
  }
  function onDragOver(e: DragEvent): void {
    if (!e.dataTransfer?.types.includes('Files')) return;
    e.preventDefault();
    e.dataTransfer.dropEffect = 'copy';
  }
  function onDragLeave(e: DragEvent): void {
    e.preventDefault();
    dragDepth = Math.max(0, dragDepth - 1);
    if (dragDepth === 0) dragging = false;
  }
  function onDrop(e: DragEvent): void {
    e.preventDefault();
    dragDepth = 0;
    dragging = false;
    const files = Array.from(e.dataTransfer?.files ?? []);
    if (files.length > 0) void importFiles(files);
  }

  /** 逐个下载所选日志（QGC 目录只读下载；本机目录走 logs 根）。 */
  function exportSelected(): void {
    const entries = pickedEntries;
    if (entries.length === 0) return;
    flashListNote({ key: 'full.full-big-a.log.listNote.exportStart', params: { count: entries.length } });
    entries.forEach((e, i) => {
      window.setTimeout(() => {
        const a = document.createElement('a');
        a.href = filesDownloadUrl(e.source === 'qgc' ? 'qgc' : 'logs', e.name);
        a.download = e.name;
        a.rel = 'noopener';
        a.style.display = 'none';
        document.body.appendChild(a);
        a.click();
        a.remove();
      }, i * 300);
    });
  }

  function startRename(name: string): void {
    renameFrom = name;
    renameDraft = name;
    renameError = '';
    renameOpen = true;
  }
  function confirmRename(): void {
    const to = renameDraft.trim();
    if (to === '') {
      renameError = { key: 'full.full-big-a.log.rename.errEmpty' };
      return;
    }
    if (to.includes('/') || to.includes('\\') || to.includes('..')) {
      renameError = { key: 'full.full-big-a.log.rename.errPath' };
      return;
    }
    if (to === renameFrom) {
      renameOpen = false;
      return;
    }
    const from = renameFrom;
    renameOpen = false;
    renameError = '';
    if (!renameLog(from, to)) renameError = { key: 'full.full-big-a.log.rename.errFailed' };
    refresh();
  }

  /** mtime 是 Unix 秒；显示成 MM-DD HH:MM 就够了（日志不会跨年） */
  function fmtDate(t: number): string {
    if (!Number.isFinite(t) || t <= 0) return '';
    const d = new Date(t * 1000);
    const p2 = (n: number): string => String(n).padStart(2, '0');
    return p2(d.getMonth() + 1) + '-' + p2(d.getDate()) + ' ' + p2(d.getHours()) + ':' + p2(d.getMinutes());
  }

  /** 秒 -> 1:23:45 / 12.3 s */
  function fmtDur(s: number): string {
    if (!Number.isFinite(s) || s <= 0) return '—';
    if (s < 60) return s.toFixed(1) + ' s';
    const h = Math.floor(s / 3600);
    const m = Math.floor((s % 3600) / 60);
    const sec = Math.floor(s % 60);
    const p2 = (n: number): string => String(n).padStart(2, '0');
    return h > 0 ? h + ':' + p2(m) + ':' + p2(sec) : m + ':' + p2(sec);
  }

  /** 数值 + 单位；0 表示"日志里没有这个量"，显示成 — 而不是 0.0（那是假数据） */
  function fmtNum(v: number, unit: string): string {
    if (!Number.isFinite(v) || v === 0) return '—';
    return (v >= 100 ? v.toFixed(0) : v.toFixed(1)) + ' ' + unit;
  }

  /** 上一次推给画布的曲线数组（只比较引用：logFeed 每帧都会换新数组） */
  let lastSeries: LogSeries[] | null = null;

  let fps = $state(0);
  let drawMs = $state(0);
  let shownPoints = $state(0);
  let split = $state(false);
  let viewRange = $state('');

  // logState 是普通对象：200 ms 镜像一次（低频，不是高频遥测）
  let snap = $state({
    available: false,
    files: logState.files,
    path: '',
    kind: '' as string,
    autopilot: '',
    durationS: 0,
    paramCount: 0,
    records: 0,
    formats: 0,
    kinds: 0,
    parseMs: 0,
    truncated: false,
    messages: logState.messages,
    msg: '',
    fields: [] as string[],
    loading: false,
    error: '',
    seriesMs: 0,
    downsampled: false,
    seriesCount: 0,
    groups: logState.groups,
    activeGroup: 0,
    mapLinked: logState.mapLinked,
    analysis: logState.analysis,
    params: {
      list: [] as { name: string; changed: boolean; points: [number, number][] }[],
      total: 0,
      changed: 0,
      note: '',
      loading: false
    },
    remote: {
      entries: logState.remote.entries,
      complete: false,
      loading: false,
      error: '',
      erasing: -1,
      erased: -1
    },
    queue: [] as number[],
    downloadCount: 0,
    download: { id: -1, received: 0, total: 0, state: '', name: '', message: '' },
    clean: {
      ...logState.clean,
      candidates: logState.clean.candidates.map((c) => ({ ...c })),
      failed: logState.clean.failed.map((f) => ({ ...f }))
    }
  });

  // ---- 文件目录：合并本机日志目录 + QGroundControl/Logs，按内容 kind 分两个固件列表 ----
  const catalogAll = $derived(buildCatalog(snap.files, qgc.entries));
  const catalogUnhidden = $derived(visibleEntries(catalogAll, hiddenKeys));
  /** 时间 / 大小筛选（在隐藏列表之后、固件分类之前应用；空筛选为恒等） */
  const catalogVisible = $derived.by(() => {
    const minBytes = filterSize;
    const minMtime = filterDays > 0 ? Date.now() / 1000 - filterDays * 86400 : 0;
    if (minBytes === 0 && minMtime === 0) return catalogUnhidden;
    return catalogUnhidden.filter((e) => e.size >= minBytes && e.mtime >= minMtime);
  });
  const apEntries = $derived(entriesForFirmware(catalogVisible, 'ap'));
  const px4Entries = $derived(entriesForFirmware(catalogVisible, 'px4'));
  const otherEntries = $derived(entriesForFirmware(catalogVisible, 'other'));
  /** 当前 catalog 里被「仅从列表移除」隐藏的条数（文件 size/mtime 变了 hiddenKey 不再命中 → 自动重新出现） */
  const hiddenCount = $derived(catalogAll.filter((e) => hiddenKeys.has(e.hiddenKey)).length);
  const fwEntries = $derived(firmware === 'ap' ? apEntries : px4Entries);
  const fwBytes = $derived(fwEntries.reduce((s, e) => s + e.size, 0));
  const pickedEntries = $derived(catalogAll.filter((e) => picked.has(e.key)));
  const pickedBytes = $derived(pickedEntries.reduce((s, e) => s + e.size, 0));
  const pickedAppNames = $derived(pickedEntries.filter((e) => e.source === 'app').map((e) => e.name));
  const pickedQgcNames = $derived(pickedEntries.filter((e) => e.source === 'qgc').map((e) => e.name));
  const pickedHasCurrent = $derived(pickedEntries.some((e) => e.name === snap.path));

  function sortCatalog(list: readonly CatalogEntry[]): CatalogEntry[] {
    const arr = [...list];
    if (sortBy === 'mtime') arr.sort((a, b) => b.mtime - a.mtime || a.name.localeCompare(b.name));
    else if (sortBy === 'size') arr.sort((a, b) => b.size - a.size || a.name.localeCompare(b.name));
    else arr.sort((a, b) => a.name.localeCompare(b.name));
    return arr;
  }
  const sortedFwEntries = $derived(sortCatalog(fwEntries));
  const sortedOtherEntries = $derived(sortCatalog(otherEntries));
  const fwGroups = $derived.by(() => {
    const groups: [string, CatalogEntry[]][] = [];
    for (const e of sortedFwEntries) {
      const d = new Date(e.mtime * 1000);
      const key =
        sortBy === 'mtime'
          ? d.getFullYear() +
            '-' +
            String(d.getMonth() + 1).padStart(2, '0') +
            '-' +
            String(d.getDate()).padStart(2, '0')
          : '';
      const hit = groups.find((g) => g[0] === key);
      if (hit === undefined) groups.push([key, [e]]);
      else hit[1].push(e);
    }
    return groups;
  });

  /** 仅从列表移除：写 hiddenKeys（磁盘文件保留）；若藏的是当前打开日志则 closeLog。 */
  function hideSelectedOnly(): void {
    if (picked.size === 0) return;
    const chosen = pickedEntries;
    const n = chosen.length;
    const closesCurrent = pickedHasCurrent;
    for (const e of chosen) hiddenKeys.add(e.hiddenKey);
    saveHiddenKeys(hiddenKeys);
    picked.clear();
    removeOpen = false;
    if (closesCurrent) {
      closeLog();
      showAnalysis = false;
    }
    flashListNote(
      closesCurrent
        ? { key: 'full.full-big-a.log.listNote.removedClosed', params: { n } }
        : { key: 'full.full-big-a.log.listNote.removed', params: { n } }
    );
    refresh();
  }

  /** 同时删除磁盘文件：app → log.delete；qgc → log.delete + source:qgc。失败项保留、原因由 logState.error 显示。 */
  function deleteSelectedFromDisk(): void {
    if (picked.size === 0) return;
    const app = pickedAppNames;
    const qgcNames = pickedQgcNames;
    const n = pickedEntries.length;
    picked.clear();
    removeOpen = false;
    listNote = '';
    if (app.length > 0) requestDelete(app);
    if (qgcNames.length > 0) requestQgcDelete(qgcNames);
    flashListNote({ key: 'full.full-big-a.log.listNote.deleteRequested', params: { n } });
    refresh();
  }

  /** 恢复显示：清空隐藏集合（连同旧文件残留的 hiddenKey 一并清掉）。 */
  function restoreHidden(): void {
    hiddenKeys.clear();
    saveHiddenKeys([]);
    picked.clear();
    flashListNote({ key: 'full.full-big-a.log.listNote.restored' });
    refresh();
  }

  /** 等后端打开本机或 QGC 日志后，再显示匹配的分析。 */
  function openCatalogEntry(e: Pick<CatalogEntry, 'source' | 'name'>): void {
    pendingAutoAnalysis = e.source === 'qgc' ? openQgcLog(e.name) : openFile(e.name);
    refresh();
  }

  function openRemoteTab(): void {
    showAnalysis = false;
    tab = 'remote';
  }
  /** 消息页签：关闭分析回到原始消息视图；还没选消息且有消息时自动选首条（曲线+字段立刻出现）。 */
  function openMsgsTab(): void {
    showAnalysis = false;
    tab = 'msgs';
    const msgs = snap.messages.length > 0 ? snap.messages : logState.messages;
    if (snap.msg === '' && msgs.length > 0) {
      pickMsg(msgs[0].name);
    } else {
      refresh();
    }
  }
  function openParamsTab(): void {
    showAnalysis = false;
    tab = 'params';
  }

  // ---- 按日志类型自动匹配分析工具（ulog→仅 PX4 飞行回顾；dataflash→17 个 AP 工具；其它/未打开→全部 18） ----
  const matchedTools = $derived(
    toolsForLogKind(ANALYSIS_TOOLS, snap.kind).map((tool) => localizeAnalysisTool(tool, currentLocale()))
  );
  const analysisGroups = $derived(buildAnalysisGroups(matchedTools, analysisSearch, currentLocale()));
  const matchedReady = $derived(matchedTools.filter((t) => analysisStatus(t.phase) === 'ready').length);
  const matchedPlanned = $derived(matchedTools.length - matchedReady);
  const analysisMatchText = $derived.by(() => {
    if (snap.kind === 'ulog' || snap.kind === 'dataflash') {
      return t('full.full-big-a.log.analysis.match', {
        kind: logKindLabel(snap.kind, currentLocale()),
        count: matchedTools.length
      });
    }
    if (snap.kind === '') return t('full.full-big-a.log.analysis.noLogAll', { count: matchedTools.length });
    return t('full.full-big-a.log.analysis.currentAll', {
      kind: logKindLabel(snap.kind, currentLocale()),
      count: matchedTools.length
    });
  });
  const analysisTipText = $derived.by(() => {
    if (snap.kind === 'ulog') return t('full.full-big-a.log.analysis.tipUlog');
    if (snap.kind === 'dataflash') {
      return t('full.full-big-a.log.analysis.tipDataflash', { count: matchedTools.length });
    }
    return t('full.full-big-a.log.analysis.tipOther', { count: ANALYSIS_TOOLS.length });
  });

  /** 日志类型自动选择工具：kind 变化或初始 config 与当前日志不匹配时归一化，并写回 config。 */
  $effect(() => {
    const kind = snap.kind;
    if (kind === 'ulog') {
      if (analysisTool !== 'px4_review') {
        if (analysisTool !== '' && ANALYSIS_BY_ID[analysisTool] !== undefined) lastApTool = analysisTool;
        analysisTool = 'px4_review';
        updateConfig?.({ analysisTool: 'px4_review' });
      }
    } else if (kind !== '' && analysisTool === 'px4_review') {
      // dataflash（以及 tlog 等非 PX4 日志）：回退到上次 AP 工具（默认 magfit）
      const fb = lastApTool !== 'px4_review' && ANALYSIS_BY_ID[lastApTool] !== undefined ? lastApTool : 'magfit';
      analysisTool = fb;
      updateConfig?.({ analysisTool: fb });
    }
  });

  function ensureQgcList(): void {
    if (!logState.qgc.loaded && !logState.qgc.loading) requestQgcList();
  }

  /** 保留天数输入是否合法；以及输入值是否仍等于已预览的天数 */
  const cleanInputDays = $derived(parseCleanDays(cleanDays));
  const cleanInputError = $derived<Note>(
    cleanDays.trim() === ''
      ? { key: 'full.full-big-a.log.clean.errEmpty' }
      : cleanInputDays === null
        ? { key: 'full.full-big-a.log.clean.errRange' }
        : ''
  );
  const cleanDaysMatch = $derived(cleanInputDays !== null && cleanInputDays === snap.clean.days);

  /** 预检里真正会被删的条目（带 reason 的表示「跳过」，不算） */
  const cleanList = $derived(snap.clean.candidates.filter((c) => c.reason === undefined));
  /** 只有「输入天数 === 已预览天数、且是一次成功的 dry-run 预览、且有候选」才允许真正删除 */
  const cleanReady = $derived(
    snap.clean.dryRun && !snap.clean.loading && snap.clean.error === '' && cleanDaysMatch && cleanList.length > 0
  );
  const cleanBytes = $derived(cleanList.reduce((s, f) => s + f.size, 0));
  const cleanNames = $derived(
    cleanList
      .slice(0, 3)
      .map((f) => f.name)
      .join(t('full.full-big-a.log.log.listSep')) + (cleanList.length > 3 ? t('full.full-big-a.log.log.etcSuffix') : '')
  );

  /** 下载中（有进度可显示） */
  const downloading = $derived(snap.download.state === 'starting' || snap.download.state === 'running');
  const dlPct = $derived(
    snap.download.total > 0 ? Math.min(100, (snap.download.received / snap.download.total) * 100) : 0
  );
  /** 待确认删除的机载日志（列表刷新后没了就自动收起确认条） */
  let remoteQuery = $state('');
  let remoteOrder = $state<RemoteLogOrder>('original');
  const remoteRows = $derived(remoteLogList(snap.remote.entries, remoteOrder, remoteQuery));
  let checkedLogs = $state<number[]>([]);
  const selectedLogs = $derived(remoteRows.filter((e) => checkedLogs.includes(e.id)));
  const remoteBusy = $derived(downloading || snap.remote.loading || snap.remote.erasing !== -1);
  function downloadLogs(ids: number[]): void {
    confirmEraseId = -1;
    checkedLogs = [];
    requestRemoteDownload(ids);
    refresh();
  }
  const eraseTarget = $derived(snap.remote.entries.find((e) => e.id === confirmEraseId) ?? null);

  /** 参数页签的可见列表：搜索 + 只看改过的 */
  const filteredParams = $derived.by(() => {
    const q = paramFilter.trim().toLowerCase();
    return snap.params.list.filter(
      (p) => (!onlyChanged || p.changed) && (q === '' || p.name.toLowerCase().includes(q))
    );
  });

  /** 参数值显示：整数不带小数，小数最多 4 位（避免 1.0000001 这种浮点尾巴） */
  function fmtParamValue(v: number): string {
    if (Number.isInteger(v) || Math.abs(v) >= 10000) return v.toFixed(0);
    return String(+v.toFixed(4));
  }

  let lastOpenedRevision = $state(-1);
  let eventFocus = $state.raw(logState.eventFocus);

  function refresh(): void {
    // 换日志就把上一次的框选区间丢掉；200 ms 轮询里同一个路径是幂等的
    syncAnalysisWindowLog(logState.path);
    if (logState.renamed !== '' && logState.renamed !== lastRenamedSeen) {
      lastRenamedSeen = logState.renamed;
      flashListNote({ key: 'full.full-big-a.log.listNote.renamed', params: { name: logState.renamed } });
    }
    const q = logState.qgc;
    qgc = {
      loading: q.loading,
      loaded: q.loaded,
      available: q.available,
      directory: q.directory,
      entries: q.entries.map((e) => ({
        name: e.name,
        size: e.size,
        mtime: e.mtime,
        kind: (e as { kind?: string }).kind ?? ''
      })),
      error: q.error
    };
    snap = {
      available: logState.available,
      files: logState.files,
      path: logState.path,
      kind: logState.kind,
      autopilot: logState.autopilot,
      durationS: logState.durationS,
      paramCount: logState.paramCount,
      records: logState.records,
      formats: logState.formats,
      kinds: logState.kinds,
      parseMs: logState.parseMs,
      truncated: logState.truncated,
      messages: logState.messages,
      msg: logState.msg,
      fields: logState.fields,
      loading: logState.loading,
      error: logState.error,
      seriesMs: logState.seriesMs,
      downsampled: logState.downsampled,
      seriesCount: logState.series.length,
      // 组是普通数组里的普通对象：拷一份引用够了，但每项都换新对象才能触发更新
      groups: logState.groups.map((g) => ({
        msg: g.msg,
        fields: g.fields.slice(),
        series: g.series,
        loading: g.loading
      })),
      activeGroup: logState.activeGroup,
      mapLinked: logState.mapLinked,
      analysis: logState.analysis,
      // 每一项都重新建对象：logState.remote 是普通对象，直接塞引用的话
      // 它内部字段变化不一定能让本面板的 $state 快照刷新。
      params: {
        list: logState.params.list,
        total: logState.params.total,
        changed: logState.params.changed,
        note: logState.params.note,
        loading: logState.params.loading
      },
      remote: {
        entries: logState.remote.entries,
        complete: logState.remote.complete,
        loading: logState.remote.loading,
        error: logState.remote.error,
        erasing: logState.remote.erasing,
        erased: logState.remote.erased
      },
      queue: logState.downloadQueue,
      downloadCount: logState.downloadCount,
      download: { ...logState.download },
      clean: {
        ...logState.clean,
        candidates: logState.clean.candidates.map((c) => ({ ...c })),
        failed: logState.clean.failed.map((f) => ({ ...f }))
      }
    };
    // **只在曲线数据真的换了才 setSeries**：这个函数每 200 ms 调一次，
    // 而 setSeries 会把视图重置成全览。无条件调用 = 用户框选放大出来的那段
    // 200 ms 后自己跳回去（"放大有 bug" 的真因）。
    if (eventFocus !== logState.eventFocus) {
      eventFocus = logState.eventFocus;
      plot?.setEventFocus(eventFocus);
    }
    if (plot !== null && logState.series !== lastSeries) {
      lastSeries = logState.series;
      // keepView：这批数据是"同一个日志的另一个时间窗口"（按视口取数），
      // 不能把用户刚放大到的视图重置回全览
      plot.setSeries(logState.series, seriesKeepView);
    }
    if (logState.path !== '' && logState.openedRevision !== lastOpenedRevision) {
      fieldsOpen = false;
      listOpen = false;
      lastOpenedRevision = logState.openedRevision;
      eventFilter = { query: '', severity: '' };
      // 按实际日志内容 kind 自动切到对应固件页签（其它/未知保持当前页签）。
      if (logState.kind === 'ulog' || logState.kind === 'dataflash') {
        const fw: FirmwareTab = logState.kind === 'ulog' ? 'px4' : 'ap';
        if (firmware !== fw) {
          firmware = fw;
          picked.clear();
          removeOpen = false;
        }
        persistFirmware(fw);
      }
      const autoShow = pendingAutoAnalysis;
      // 主区正在文件页显示分析（自动匹配结果）时，再换日志也保持分析视图；
      // 工具页 PX4 日志下拉（tab==='analysis'）保持工具页；恢复日志等其它路径仍按原行为切到「消息」。
      const keepAnalysis = !autoShow && showAnalysis && tab === 'files';
      pendingAutoAnalysis = false;
      if (autoShow || keepAnalysis) {
        showAnalysis = true;
        tab = 'files';
        // PX4 飞行回顾自带自动运行；AP 概要需要显式请求 log.analysis
        if (logState.kind !== 'ulog') requestAnalysis();
      } else if (tab !== 'analysis') {
        tab = 'msgs';
      }
    }
    // 打开失败 / 其它 error：清掉待自动分析标记，避免影响下一次打开
    if (logState.error !== '') pendingAutoAnalysis = false;
  }

  function locateEvent(timeUs: number, label: string, checkId?: string): void {
    listOpen = false;
    if (checkId && logState.kind === 'dataflash' && !logState.groups.length) {
      const sources: Record<string, [string, string[]]> = {
        gps: ['GPS', ['Status']],
        battery: ['BAT', ['Volt']],
        vibration: ['VIBE', ['VibeX', 'VibeY', 'VibeZ']],
        ekf_innovation: ['XKF4', ['SV']]
      };
      const source = sources[checkId];
      if (source) {
        const [name, fields] = source;
        const message = logState.messages.find((m) => m.name === name);
        const available = fields.filter((field) => message?.fields.includes(field));
        if (available.length) requestSeries(name, available);
      }
    }
    if (logState.groups.length === 0) {
      const preferred = logState.kind === 'ulog' ? 'vehicle_attitude' : 'ATT';
      const msg =
        logState.messages.find((m) => m.name === preferred && defaultFields(m.name).length) ??
        logState.messages.find((m) => defaultFields(m.name).length);
      if (msg) requestSeries(msg.name, defaultFields(msg.name));
    }
    focusLogEvent(timeUs, label);
    if (!logState.eventFocus) return;
    window.clearTimeout(viewTimer);
    setAnalysisWindow(logState.eventFocus.t0 / 1e6, logState.eventFocus.t1 / 1e6);
    showAnalysis = false;
    tab = 'msgs';
    refresh();
  }

  /**
   * 视口变化 → 按新窗口取数（去抖 180 ms）。
   *
   * 为什么要去抖：拖拽平移会连续触发；框选松手只触发一次但滚轮会连发。
   * 每帧都发 log.series 会把 WS 打满，而且服务端要重新遍历记录。
   */
  let viewTimer = 0;
  function onViewChange(t0: number, t1: number): void {
    // 曲线上框选/平移/缩放 → 分析页时间轴同步；双击回全览时 setAnalysisWindow 会清掉选区。
    setAnalysisWindow(t0 / 1e6, t1 / 1e6);
    window.clearTimeout(viewTimer);
    viewTimer = window.setTimeout(() => {
      requestViewport(t0, t1);
    }, 180);
  }

  onMount(() => {
    if (el === undefined) return;
    const p = createLogPlot(el, {
      onViewChange,
      onCursor: setCursor,
      measurement: () => measurement?.overlay(),
      pickTime: (t) => measurement?.pick(t) ?? false
    });
    plot = p;
    p.setEventFocus(eventFocus);
    p.start();
    const unregister = registerPanelFps(panelId, () => p.fps);

    const stats: LogPlotStats = {
      fps: 0,
      drawMs: 0,
      series: 0,
      points: 0,
      spanS: 0,
      split: false,
      hasData: false,
      allFromS: 0,
      allToS: 0,
      viewFromS: 0,
      viewToS: 0
    };
    const poll = window.setInterval(() => {
      // 取数预算跟绘图区像素宽度走（2×：每列可能要 min+max 两个点）
      if (el !== undefined) setPointsBudget(el.getBoundingClientRect().width);
      refresh();
      p.readStats(stats);
      // 没有数据点时 all 是 0..1 的占位值，不能当日志时间范围发出去
      if (stats.hasData) setAnalysisFullRange(stats.allFromS, stats.allToS);
      fps = Math.round(stats.fps);
      drawMs = Math.round(stats.drawMs * 100) / 100;
      shownPoints = stats.points;
      split = stats.split;
      viewRange = stats.viewFromS.toFixed(1) + '–' + stats.viewToS.toFixed(1) + ' s';
    }, 200);

    // 先尝试恢复上次打开的日志与字段（刷新页面后不该从零开始）
    restoreView();
    requestList();
    // QGroundControl/Logs 列表：挂载时若尚未请求过就先取一次（文件页固件列表 / PX4 回顾下拉共用）
    ensureQgcList();
    refresh();

    return () => {
      window.clearInterval(poll);
      unregister();
      p.stop();
      plot = null;
    };
  });

  function pickMsg(name: string): void {
    listOpen = false;
    // 点消息项 = 回到原始消息视图：分析页会盖住曲线，必须先关掉分析再请求字段曲线。
    showAnalysis = false;
    tab = 'msgs';
    const fields = defaultFields(name);
    requestSeries(name, fields);
    refresh();
  }

  function toggleField(f: string): void {
    if (snap.msg === '') return;
    showAnalysis = false;
    tab = 'msgs';
    const next = snap.fields.includes(f) ? snap.fields.filter((x) => x !== f) : [...snap.fields, f];
    if (next.length === 0) return;
    // 只改「当前组」：其它组的曲线不重新请求（否则点一下 chip 全部重算一遍）
    setActiveFields(next);
    refresh();
  }

  /** 消息项 ＋ / 「＋ 叠一组」加曲线：一律回到消息视图（分析页不能盖住新加的曲线）。 */
  function addMsgGroup(name: string): void {
    listOpen = false;
    showAnalysis = false;
    tab = 'msgs';
    addSeriesGroup(name, defaultFields(name));
    refresh();
  }
  function addCurrentGroup(): void {
    if (snap.msg === '') return;
    showAnalysis = false;
    tab = 'msgs';
    addSeriesGroup(snap.msg, snap.fields);
    refresh();
  }
  function selectGroup(i: number): void {
    showAnalysis = false;
    tab = 'msgs';
    setActiveGroup(i);
    refresh();
  }
  function removeGroupAt(i: number): void {
    showAnalysis = false;
    tab = 'msgs';
    removeGroup(i);
    refresh();
  }
  /** 格式徽标：用户一眼要知道"这是哪个固件的日志" */
  function kindLabel(kind: string, autopilot: string): string {
    if (kind === 'dataflash') return 'ArduPilot DataFlash';
    if (kind === 'ulog') return 'PX4 ULog';
    if (kind === 'tlog')
      return 'MAVLink tlog' + (autopilot === 'ArduPilot' ? t('full.full-big-a.log.kind.tlogAp') : '');
    return kind;
  }

  /** 检查项颜色：error 红、warn 黄、info 灰 */
  function lvClass(level: string): string {
    return 'lv-' + (level === 'error' || level === 'warn' ? level : 'info');
  }
</script>

<div class="lp" class:reading={!!snap.path && !listOpen}>
  <div class="bar">
    {#if snap.path}
      <button class="tb list-toggle" aria-expanded={listOpen} onclick={() => (listOpen = !listOpen)}>
        {listOpen ? t('full.full-big-a.log.list.collapse') : t('full.full-big-a.log.list.show')}
      </button>
      {#if !showAnalysis && tab !== 'analysis' && snap.groups.length}
        <button
          class="tb list-toggle"
          class:on={fieldsOpen}
          aria-expanded={fieldsOpen}
          onclick={() => (fieldsOpen = !fieldsOpen)}
        >
          {t('full.full-big-a.log.fields.title')}
        </button>
      {/if}
    {/if}
    <button
      class="tb"
      onclick={() => {
        requestList();
        requestQgcList();
        refresh();
      }}
    >
      {t('full.full-big-a.log.refresh')}
    </button>
    <button
      class="tb"
      onclick={() => fileEl?.click()}
      disabled={importing}
      title={t('full.full-big-a.log.import.title')}
    >
      {importing ? t('full.full-big-a.log.import.importing') : t('full.full-big-a.log.import.button')}
    </button>
    <input bind:this={fileEl} type="file" accept=".bin,.ulg,.tlog,.mcap" onchange={onPickFile} style="display:none" />
    {#if snap.path !== ''}
      <button
        class="tb"
        onclick={() => {
          closeLog();
          showAnalysis = false;
          tab = 'files';
          refresh();
        }}
      >
        {t('full.full-big-a.log.close')}
      </button>
      <span class="tag" title={snap.path}>{snap.path}</span>
      <span class="badge">{kindLabel(snap.kind, snap.autopilot)}</span>
      <button
        class="tb"
        class:on={showAnalysis}
        onclick={() => {
          // 在「工具」页签上点分析：左栏回到文件列表，主区再切到分析视图（否则两套视图打架）。
          if (tab === 'analysis') tab = 'files';
          listOpen = false;
          showAnalysis = !showAnalysis;
          // .ulg：主区显示 PX4 飞行回顾（自带自动运行）；其它类型：AP 飞行概要，需要请求 log.analysis。
          if (showAnalysis && snap.kind !== 'ulog') requestAnalysis();
        }}
        title={snap.kind === 'ulog'
          ? t('full.full-big-a.log.analysis.ulogTitle')
          : t('full.full-big-a.log.analysis.apTitle')}
      >
        {t('full.full-big-a.log.analysis.title')}
      </button>
      <button
        class="tb"
        class:on={snap.mapLinked}
        onclick={() => {
          setMapLinked(!snap.mapLinked);
          refresh();
        }}
        title={t('full.full-big-a.log.mapLinked.title')}
      >
        {t('full.full-big-a.log.mapLinked')}
      </button>
      <span class="kv">
        {t('full.full-big-a.log.stats.records', {
          records: snap.records,
          kinds: snap.kinds,
          params: snap.paramCount,
          ms: snap.parseMs
        })}
      </span>
    {/if}
    <span class="grow"></span>
    <span class="stat">
      {t('full.full-big-a.log.stat.fps', { fps, drawMs, shown: shownPoints })}{snap.downsampled
        ? t('full.full-big-a.log.stat.downsampled')
        : ''}
    </span>
  </div>

  {#if snap.truncated}
    <div class="note">{t('full.full-big-a.log.truncated.note')}</div>
  {/if}
  {#if snap.error !== ''}
    <div class="note err">{snap.error}</div>
  {:else if !snap.available}
    <div class="note">{t('full.full-big-a.log.noConnection')}</div>
  {/if}

  <div class="body">
    <div
      class="side"
      role="region"
      aria-label={t('full.full-big-a.log.side.aria')}
      ondragenter={onDragEnter}
      ondragover={onDragOver}
      ondragleave={onDragLeave}
      ondrop={onDrop}
    >
      <div class="tabs">
        <button class="tab" class:on={tab === 'remote'} onclick={openRemoteTab}>
          {t('full.full-big-a.log.tab.remote')}
        </button>
        <button class="tab" class:on={tab === 'files'} onclick={() => (tab = 'files')}>
          {t('full.full-big-a.log.tab.files')}
        </button>
        <button class="tab" class:on={tab === 'msgs'} onclick={openMsgsTab}>{t('full.full-big-a.log.tab.msgs')}</button>
        <button class="tab" class:on={tab === 'params'} onclick={openParamsTab}>
          {t('full.full-big-a.log.tab.params')}
        </button>
        <button
          class="tab"
          class:on={tab === 'analysis'}
          title={t('full.full-big-a.log.tools.title', { ready: ANALYSIS_READY_COUNT, planned: ANALYSIS_PLANNED_COUNT })}
          onclick={openAnalysisTab}
        >
          {t('full.full-big-a.log.tab.tools')}
        </button>
      </div>

      {#snippet catalogRow(e: CatalogEntry)}
        <div class="frow catrow">
          <input
            type="checkbox"
            class="pickbox"
            checked={picked.has(e.key)}
            aria-label={t('full.full-big-a.log.catalog.select', { name: e.name })}
            title={t('full.full-big-a.log.catalog.removeTitle')}
            onchange={() => togglePick(e.key)}
          />
          <button
            type="button"
            class="item qitem catitem"
            class:on={snap.path === e.name}
            title={e.name +
              ' · ' +
              catalogKindLabel(e.kind) +
              ' · ' +
              fmtDate(e.mtime) +
              ' · ' +
              formatBytes(e.size) +
              ' · ' +
              (e.source === 'qgc' ? 'QGroundControl/Logs' : t('full.full-big-a.log.catalog.sourceApp'))}
            onclick={() => openCatalogEntry(e)}
          >
            <span class="qtop">
              <span class="nm">{e.name}</span>
              <span class="qbadge {e.firmware === 'px4' ? 'ulg' : e.kind === 'dataflash' ? 'bin' : 'other'}">
                {catalogKindLabel(e.kind)}
              </span>
            </span>
            <span class="qmeta">
              <span class="meta">{fmtDate(e.mtime)}</span>
              <span class="sub">{formatBytes(e.size)}</span>
            </span>
          </button>
        </div>
      {/snippet}

      {#if tab === 'remote'}
        <div class="rlhead">
          <button
            class="tb"
            onclick={() => {
              checkedLogs = [];
              requestRemoteList();
              refresh();
            }}
            disabled={remoteBusy}
          >
            {snap.remote.loading ? t('full.full-big-a.log.remote.loading') : t('full.full-big-a.log.remote.list')}
          </button>
          {#if snap.remote.entries.length > 0}
            <span class="dim">
              {t('full.full-big-a.log.remote.count', { shown: remoteRows.length, total: snap.remote.entries.length })}
            </span>
          {/if}
        </div>

        {#if snap.downloadCount > 1}
          <div class="note" role="status">
            {t('full.full-big-a.log.remote.batchProgress', {
              done: snap.downloadCount - snap.queue.length,
              total: snap.downloadCount
            })}
          </div>
        {/if}
        {#if downloading}
          <div class="dl">
            <div class="dlrow">
              <span>{t('full.full-big-a.log.remote.downloading', { id: snap.download.id })}</span>
              <span class="grow"></span>
              <button class="tb danger" onclick={() => cancelRemoteDownload()}>
                {snap.queue.length > 1
                  ? t('full.full-big-a.log.remote.cancelQueue')
                  : t('full.full-big-a.log.remote.cancel')}
              </button>
            </div>
            <div class="pbar"><div class="pfill" style="width:{dlPct}%"></div></div>
            <div class="dim">
              {formatBytes(snap.download.received)} / {formatBytes(snap.download.total)}
              （{dlPct.toFixed(0)}%）
            </div>
          </div>
        {:else if snap.download.state === 'done'}
          <div class="note ok">
            <div class="dlrow">
              <span class="nm" title={snap.download.name}>
                {t('full.full-big-a.log.remote.downloaded', { name: snap.download.name })}
              </span>
              <span class="grow"></span>
              <button
                class="tb"
                disabled={snap.loading || !snap.download.name}
                onclick={() => openCatalogEntry({ source: 'app', name: snap.download.name })}
              >
                {snap.loading ? t('full.full-big-a.log.remote.opening') : t('full.full-big-a.log.remote.openAnalysis')}
              </button>
            </div>
          </div>
        {:else if snap.download.state === 'error'}
          <div class="note err">
            {t('full.full-big-a.log.remote.downloadFailed', { id: snap.download.id, message: snap.download.message })}
          </div>
          {#if snap.queue.length}
            <button class="tb" disabled={remoteBusy} onclick={() => downloadLogs(snap.queue)}>
              {t('full.full-big-a.log.remote.retryRemaining', { n: snap.queue.length })}
            </button>
          {/if}
        {:else if snap.download.state === 'cancelled'}
          <div class="note">{t('full.full-big-a.log.remote.cancelled')}</div>
        {/if}

        {#if snap.remote.erasing !== -1}
          <div class="note">{t('full.full-big-a.log.remote.erasing', { id: snap.remote.erasing })}</div>
        {:else if snap.remote.erased !== -1}
          <div class="note ok">{t('full.full-big-a.log.remote.erased', { id: snap.remote.erased })}</div>
        {/if}
        {#if snap.remote.error !== ''}
          <div class="note err">{t('full.full-big-a.log.remote.error', { error: snap.remote.error })}</div>
        {/if}

        {#if eraseTarget !== null}
          <div class="delbar">
            <span>
              {t('full.full-big-a.log.remote.eraseConfirm', {
                id: eraseTarget.id,
                size: formatBytes(eraseTarget.size),
                when: eraseTarget.time_utc > 0 ? ' · ' + fmtDate(eraseTarget.time_utc) : ''
              })}
            </span>
            <span class="grow"></span>
            <button class="tb" onclick={() => (confirmEraseId = -1)}>{t('full.full-big-a.log.remote.cancel')}</button>
            <button
              class="tb danger"
              disabled={remoteBusy}
              onclick={() => {
                requestRemoteErase(eraseTarget.id);
                confirmEraseId = -1;
                refresh();
              }}
            >
              {t('full.full-big-a.log.remote.confirmDelete')}
            </button>
          </div>
        {/if}

        {#if !snap.remote.complete && snap.remote.entries.length > 0}
          <div class="note">{t('full.full-big-a.log.remote.incomplete')}</div>
        {/if}
        {#if snap.remote.entries.length === 0}
          <div class="empty">
            {t('full.full-big-a.log.remote.emptyHint')}
          </div>
        {/if}
        {#if snap.remote.entries.length > 0}
          <div class="remote-filter">
            <input
              class="flt"
              type="search"
              placeholder={t('full.full-big-a.log.remote.searchPlaceholder')}
              aria-label={t('full.full-big-a.log.remote.searchAria')}
              bind:value={remoteQuery}
            />
            <select class="flt" bind:value={remoteOrder} aria-label={t('full.full-big-a.log.remote.sortAria')}>
              <option value="original">{t('full.full-big-a.log.remote.order.original')}</option>
              <option value="newest">{t('full.full-big-a.log.remote.order.newest')}</option>
              <option value="oldest">{t('full.full-big-a.log.remote.order.oldest')}</option>
              <option value="largest">{t('full.full-big-a.log.remote.order.largest')}</option>
            </select>
          </div>
          {#if remoteRows.length && !downloading}
            <div class="remote-filter">
              <button
                class="tb"
                disabled={remoteBusy}
                onclick={() => {
                  checkedLogs = selectedLogs.length === remoteRows.length ? [] : remoteRows.map((e) => e.id);
                }}
              >
                {selectedLogs.length === remoteRows.length
                  ? t('full.full-big-a.log.remote.clear')
                  : t('full.full-big-a.log.remote.selectAll')}
              </button>
              <button
                class="tb"
                disabled={remoteBusy || !selectedLogs.length}
                onclick={() => downloadLogs(selectedLogs.map((e) => e.id))}
              >
                {t('full.full-big-a.log.remote.downloadSelected', {
                  n: selectedLogs.length,
                  size: formatBytes(selectedLogs.reduce((n, e) => n + e.size, 0))
                })}
              </button>
            </div>
          {/if}
          {#if !remoteRows.length}<div class="empty">{t('full.full-big-a.log.remote.noMatch')}</div>{/if}
        {/if}
        {#each remoteRows as e (e.id)}
          <div class="frow">
            <input
              type="checkbox"
              aria-label={t('full.full-big-a.log.remote.selectAria', { id: e.id })}
              value={e.id}
              bind:group={checkedLogs}
              disabled={remoteBusy}
            />
            <button class="item" disabled={remoteBusy} onclick={() => downloadLogs([e.id])}>
              <span class="nm">#{e.id}{e.last ? t('full.full-big-a.log.remote.latest') : ''}</span>
              <span class="meta">{e.time_utc > 0 ? fmtDate(e.time_utc) : t('full.full-big-a.log.remote.noTime')}</span>
              <span class="sub">{formatBytes(e.size)}</span>
            </button>
            <button
              class="tb danger"
              title={t('full.full-big-a.log.remote.deleteTitle')}
              disabled={remoteBusy}
              onclick={() => (confirmEraseId = e.id)}
            >
              {t('full.full-big-a.log.remote.delete')}
            </button>
          </div>
        {/each}
      {:else if tab === 'files'}
        {#if dragging}
          <div class="dragmask">{t('full.full-big-a.log.dragmask')}</div>
        {/if}
        <div class="fwtabs" role="tablist" aria-label={t('full.full-big-a.log.fwtabs.aria')}>
          <button
            type="button"
            role="tab"
            class="fwtab"
            class:on={firmware === 'ap'}
            data-fw="ap"
            aria-selected={firmware === 'ap'}
            onclick={() => setFirmware('ap')}
          >
            {t('full.full-big-a.log.fwtabs.ap')} <span class="fwcount">{apEntries.length}</span>
          </button>
          <button
            type="button"
            role="tab"
            class="fwtab"
            class:on={firmware === 'px4'}
            data-fw="px4"
            aria-selected={firmware === 'px4'}
            onclick={() => setFirmware('px4')}
          >
            {t('full.full-big-a.log.fwtabs.px4')} <span class="fwcount">{px4Entries.length}</span>
          </button>
        </div>
        <div class="sortbar">
          <span class="dim">
            {t('full.full-big-a.log.sort.count', { count: fwEntries.length, size: formatBytes(fwBytes) })}
          </span>
          <span class="grow"></span>
          <select
            class="flt"
            bind:value={filterDays}
            title={t('full.full-big-a.log.filter.timeTitle')}
            aria-label={t('full.full-big-a.log.filter.timeTitle')}
          >
            <option value={0}>{t('full.full-big-a.log.filter.allTime')}</option>
            <option value={7}>{t('full.full-big-a.log.filter.days7')}</option>
            <option value={30}>{t('full.full-big-a.log.filter.days30')}</option>
            <option value={90}>{t('full.full-big-a.log.filter.days90')}</option>
          </select>
          <select
            class="flt"
            bind:value={filterSize}
            title={t('full.full-big-a.log.filter.sizeTitle')}
            aria-label={t('full.full-big-a.log.filter.sizeTitle')}
          >
            <option value={0}>{t('full.full-big-a.log.filter.allSize')}</option>
            <option value={102400}>≥ 100 KB</option>
            <option value={1048576}>≥ 1 MB</option>
            <option value={10485760}>≥ 10 MB</option>
          </select>
          <button
            class="tb"
            class:on={sortBy === 'mtime'}
            title={t('full.full-big-a.log.sort.timeTitle')}
            onclick={() => (sortBy = 'mtime')}
          >
            {t('full.full-big-a.log.sort.time')}
          </button>
          <button
            class="tb"
            class:on={sortBy === 'size'}
            title={t('full.full-big-a.log.sort.sizeTitle')}
            onclick={() => (sortBy = 'size')}
          >
            {t('full.full-big-a.log.sort.size')}
          </button>
          <button
            class="tb"
            class:on={sortBy === 'name'}
            title={t('full.full-big-a.log.sort.nameTitle')}
            onclick={() => (sortBy = 'name')}
          >
            {t('full.full-big-a.log.sort.name')}
          </button>
          <button class="tb" title={t('full.full-big-a.log.sort.cleanTitle')} onclick={openClean}>
            {t('full.full-big-a.log.sort.clean')}
          </button>
        </div>
        {#if listNote !== ''}
          <div class="note ok listnote">{noteText(listNote)}</div>
        {/if}
        {#if picked.size > 0}
          <div class="delbar">
            <span>{t('full.full-big-a.log.picked.summary', { n: picked.size, size: formatBytes(pickedBytes) })}</span>
            <span class="grow"></span>
            <button class="tb" onclick={() => picked.clear()}>{t('full.full-big-a.log.picked.clear')}</button>
            <button
              class="tb"
              type="button"
              title={t('full.full-big-a.log.picked.exportTitle')}
              onclick={exportSelected}
            >
              {t('full.full-big-a.log.picked.export')}
            </button>
            {#if pickedAppNames.length === 1 && !pickedHasCurrent}
              <button class="tb" type="button" onclick={() => startRename(pickedAppNames[0]!)}>
                {t('full.full-big-a.log.picked.rename')}
              </button>
            {/if}
            <button
              class="tb danger"
              onclick={() => {
                cleanOpen = false;
                removeOpen = true;
              }}
            >
              {t('full.full-big-a.log.picked.remove')}
            </button>
          </div>
        {/if}
        {#if renameOpen}
          <div class="confirm">
            <b>{t('full.full-big-a.log.rename.title')}</b>
            <input
              class="rninp"
              type="text"
              bind:value={renameDraft}
              aria-label={t('full.full-big-a.log.rename.inputAria')}
              onkeydown={(e) => {
                if (e.key === 'Enter') confirmRename();
                if (e.key === 'Escape') {
                  renameOpen = false;
                  renameError = '';
                }
              }}
            />
            <div class="dim small">
              {t('full.full-big-a.log.rename.help')}
            </div>
            {#if renameError !== ''}<span class="err">{noteText(renameError)}</span>{/if}
            <div class="cbtn">
              <button class="tb" type="button" onclick={confirmRename}>{t('full.full-big-a.log.rename.ok')}</button>
              <button
                class="tb"
                type="button"
                onclick={() => {
                  renameOpen = false;
                  renameError = '';
                }}
              >
                {t('full.full-big-a.log.remote.cancel')}
              </button>
            </div>
          </div>
        {/if}
        {#if cleanOpen}
          <div class="confirm">
            <b>{t('full.full-big-a.log.clean.title')}</b>
            <span class="dim">
              {t('full.full-big-a.log.clean.warning')}
            </span>
            <div class="cbtn">
              <label class="days">
                {t('full.full-big-a.log.clean.keep')}
                <input
                  type="number"
                  min="1"
                  max="3650"
                  value={cleanDays}
                  disabled={snap.clean.loading}
                  oninput={(e) => onCleanDaysInput(e.currentTarget.value)}
                  title={t('full.full-big-a.log.clean.daysTitle')}
                />
                {t('full.full-big-a.log.clean.daysUnit')}
              </label>
              <button class="tb" disabled={snap.clean.loading || cleanInputDays === null} onclick={previewClean}>
                {t('full.full-big-a.log.clean.preview')}
              </button>
              <button class="tb danger" disabled={!cleanReady} onclick={doClean}>
                {t('full.full-big-a.log.clean.cleanCount', { n: cleanList.length })}
              </button>
              <button class="tb" onclick={() => (cleanOpen = false)}>
                {snap.clean.dryRun ? t('full.full-big-a.log.remote.cancel') : t('full.full-big-a.log.close')}
              </button>
            </div>
            {#if snap.clean.loading}
              <span class="dim">
                {snap.clean.dryRun ? t('full.full-big-a.log.clean.checking') : t('full.full-big-a.log.clean.cleaning')}
              </span>
            {:else}
              {#if cleanInputError !== ''}
                <span class="err">{noteText(cleanInputError)}</span>
              {:else if snap.clean.dryRun && !cleanDaysMatch}
                <span class="err">{t('full.full-big-a.log.clean.daysChanged')}</span>
              {/if}
              {#if snap.clean.error !== ''}
                <span class="err">{snap.clean.error}</span>
              {/if}
              {#if snap.clean.dryRun && snap.clean.error === '' && cleanDaysMatch && cleanList.length > 0}
                <span class="dim">
                  {t('full.full-big-a.log.clean.summary', {
                    names: cleanNames,
                    size: formatBytes(cleanBytes),
                    days: snap.clean.days
                  })}
                </span>
              {:else if snap.clean.dryRun && snap.clean.error === '' && cleanInputError === '' && cleanList.length === 0}
                <span class="dim">{t('full.full-big-a.log.clean.none', { days: snap.clean.days })}</span>
              {/if}
              {#if !snap.clean.dryRun}
                {#if snap.clean.failed.length > 0}
                  <!-- 部分失败：clean.error 已给出「删了 N 个，失败 M 个：原因」摘要，这里再逐条列出失败文件 -->
                  <div class="faillist">
                    {#each snap.clean.failed as f, i (i)}
                      <div>· {f.name}：{f.reason || t('full.full-big-a.log.clean.reasonUnknown')}</div>
                    {/each}
                  </div>
                {:else if snap.clean.error === '' && snap.clean.removed > 0}
                  <span class="ok">
                    {t('full.full-big-a.log.clean.deleted', {
                      removed: snap.clean.removed,
                      freed: formatBytes(snap.clean.freed)
                    })}
                  </span>
                {:else if snap.clean.error === ''}
                  <span class="dim">{t('full.full-big-a.log.clean.doneEmpty')}</span>
                {/if}
              {/if}
            {/if}
          </div>
        {/if}
        {#if sortedFwEntries.length === 0}
          <div class="empty">{t('full.full-big-a.log.files.empty')}</div>
        {:else}
          {#each fwGroups as [day, list] (day)}
            {#if day !== ''}<div class="day">
                {t('full.full-big-a.log.files.dayCount', { day, count: list.length })}
              </div>{/if}
            {#each list as e (e.key)}
              {@render catalogRow(e)}
            {/each}
          {/each}
        {/if}
        {#if hiddenCount > 0}
          <div class="hiddenbar">
            <span>{t('full.full-big-a.log.hidden.summary', { n: hiddenCount })}</span>
            <button class="tb" type="button" onclick={restoreHidden}>{t('full.full-big-a.log.hidden.restore')}</button>
          </div>
        {/if}
        {#if otherEntries.length > 0}
          <details class="otherfiles">
            <summary>{t('full.full-big-a.log.other.summary', { n: otherEntries.length })}</summary>
            {#each sortedOtherEntries as e (e.key)}
              {@render catalogRow(e)}
            {/each}
          </details>
        {/if}
        {#if removeOpen}
          <div class="confirm removebox" role="dialog" aria-label={t('full.full-big-a.log.remove.aria')}>
            <b>{t('full.full-big-a.log.remove.title', { n: picked.size, size: formatBytes(pickedBytes) })}</b>
            <div class="dim">{t('full.full-big-a.log.remove.prompt')}</div>
            <button type="button" class="tb removeopt" onclick={hideSelectedOnly}>
              {t('full.full-big-a.log.remove.hideOnly')}
            </button>
            <div class="dim small">
              {t('full.full-big-a.log.remove.hideHint')}{pickedHasCurrent
                ? t('full.full-big-a.log.remove.hideHintCurrent')
                : ''}
            </div>
            <button type="button" class="tb danger removeopt" onclick={deleteSelectedFromDisk}>
              {t('full.full-big-a.log.remove.deleteDisk')}
            </button>
            <div class="dim small">
              {t('full.full-big-a.log.remove.deleteHint')}{pickedQgcNames.length > 0
                ? t('full.full-big-a.log.remove.deleteHintQgc', { n: pickedQgcNames.length })
                : ''}
            </div>
            <div class="cbtn">
              <button type="button" class="tb" onclick={() => (removeOpen = false)}>
                {t('full.full-big-a.log.remote.cancel')}
              </button>
            </div>
          </div>
        {/if}
      {:else if tab === 'params'}
        {#if snap.params.loading && snap.params.list.length === 0}
          <div class="empty">{t('full.full-big-a.log.params.loading')}</div>
        {:else if snap.params.list.length === 0}
          <div class="empty">{snap.params.note || t('full.full-big-a.log.params.empty')}</div>
        {:else}
          <div class="sortbar">
            <span class="dim">
              {t('full.full-big-a.log.params.summary', { total: snap.params.total, changed: snap.params.changed })}
            </span>
            <span class="grow"></span>
            <button
              class="tb"
              class:on={onlyChanged}
              title={t('full.full-big-a.log.params.onlyChangedTitle')}
              onclick={() => (onlyChanged = !onlyChanged)}
            >
              {t('full.full-big-a.log.params.onlyChanged')}
            </button>
          </div>
          <input
            class="psearch"
            placeholder={t('full.full-big-a.log.params.searchPlaceholder')}
            bind:value={paramFilter}
          />
          {#if snap.params.note !== ''}
            <div class="note">{snap.params.note}</div>
          {/if}
          {#if filteredParams.length === 0}
            <div class="empty">
              {onlyChanged ? t('full.full-big-a.log.params.noChanged') : t('full.full-big-a.log.params.noMatch')}
            </div>
          {/if}
          {#each filteredParams as p (p.name)}
            <div class="prow">
              <div class="ptop">
                <span class="pname">{p.name}</span>
                {#if p.changed}<span class="pchg">
                    {t('full.full-big-a.log.params.changedCount', { n: p.points.length - 1 })}
                  </span>{/if}
              </div>
              <div class="pvals">
                {#each p.points as [t, v], i (i)}
                  {#if i > 0}<span class="parr">→</span>{/if}
                  <span class="pval" class:on={p.changed}>{fmtParamValue(v)}</span>
                  {#if i > 0}<span class="ptime">{t.toFixed(1)}s</span>{/if}
                {/each}
              </div>
            </div>
          {/each}
        {/if}
      {:else if tab === 'msgs'}
        {#if snap.messages.length === 0}
          <div class="empty">{t('full.full-big-a.log.msgs.empty')}</div>
        {/if}
        {#each snap.messages as m (m.name)}
          <div class="frow">
            <button class="item" class:on={snap.msg === m.name} onclick={() => pickMsg(m.name)}>
              <span class="nm">{m.name}</span>
              <span class="sub">{m.count}</span>
            </button>
            <button class="addbtn" title={t('full.full-big-a.log.msgs.addTitle')} onclick={() => addMsgGroup(m.name)}>
              ＋
            </button>
          </div>
        {/each}
      {:else if tab === 'analysis'}
        <div class="analysis-side">
          <input
            class="psearch"
            type="search"
            placeholder={t('full.full-big-a.log.analysis.filterPlaceholder')}
            aria-label={t('full.full-big-a.log.analysis.filterAria')}
            bind:value={analysisSearch}
          />
          <div class="analysis-status" aria-label={t('full.full-big-a.log.analysis.statusAria')}>
            <span class="as-match">{analysisMatchText}</span>
            <span class="as-ready"><i></i>{t('full.full-big-a.log.analysis.ready', { n: matchedReady })}</span>
            <span class="as-planned"><i></i>{t('full.full-big-a.log.analysis.planned', { n: matchedPlanned })}</span>
          </div>
          <div class="analysis-tip">{analysisTipText}</div>
          <div class="analysis-list">
            {#each analysisGroups as g (g.name)}
              <div class="agroup">
                <div class="agtitle">{analysisCategoryLabel(g.name, currentLocale())}</div>
                {#each g.tools as t (t.id)}
                  <button
                    type="button"
                    class="aitem"
                    class:on={analysisTool === t.id}
                    class:planned={analysisStatus(t.phase) === 'planned'}
                    title={t.summary}
                    onclick={() => pickAnalysisTool(t.id)}
                  >
                    <span class="anm">{t.name}</span>
                    {#if analysisStatus(t.phase) === 'planned'}<span class="aphase">
                        {statusLabel('planned', currentLocale())}
                      </span>{/if}
                  </button>
                {/each}
              </div>
            {/each}
            {#if analysisGroups.length === 0}
              <div class="empty">
                {t('full.full-big-a.log.analysis.noMatch', {
                  query: analysisSearch,
                  total: matchedTools.length,
                  ready: matchedReady,
                  planned: matchedPlanned
                })}
              </div>
            {/if}
          </div>
        </div>
      {/if}
    </div>

    <div class="main">
      {#if tab === 'analysis'}
        <AnalysisToolView
          tool={analysisTool}
          logPath={snap.path}
          logKind={snap.kind}
          onpick={pickAnalysisTool}
          onLocate={locateEvent}
          onplot={() => {
            tab = 'files';
            showAnalysis = false;
          }}
        />
      {:else if showAnalysis}
        {#if snap.kind === 'ulog'}
          <!-- .ulg 自动匹配 PX4 飞行回顾（组件内部自动运行 / 取消 / 导出；自带聚合 PX4 日志选择器：本机日志目录 + QGroundControl/Logs） -->
          <Px4ReviewView logPath={snap.path} logKind={snap.kind} onLocate={locateEvent} bind:eventFilter />
        {:else}
          <div class="an">
            {#if snap.analysis === null}
              <div class="empty">
                {snap.path === '' ? t('full.full-big-a.log.msgs.empty') : t('full.full-big-a.log.analysis.analyzing')}
              </div>
            {:else}
              {#if snap.kind === 'dataflash'}
                {@const report = snap.analysis}
                {#key snap.path}
                  <LogReview
                    source="ArduPilot DataFlash"
                    checks={report.checks.map((c) => ({
                      id: c.id,
                      timeUs: c.time_us,
                      level: c.level,
                      title: c.name,
                      message: c.detail
                    }))}
                    points={reviewTimeline(report.events, report.flight.modes, 0, report.duration_s)}
                    duration={report.duration_s}
                    onLocate={locateEvent}
                  />
                {/key}
              {/if}
              <div class="anhead">
                <span class="fw">
                  {snap.analysis.firmware === '' ? t('full.full-big-a.log.analysis.fwUnknown') : snap.analysis.firmware}
                </span>
                <span class="grow"></span>
                <span class="dim">
                  {t('full.full-big-a.log.analysis.records', {
                    records: snap.analysis.records,
                    messages: snap.analysis.messages,
                    params: snap.analysis.params
                  })}
                </span>
              </div>

              <div class="cards">
                <div class="card">
                  <span class="cl">{t('full.full-big-a.log.card.duration')}</span><span class="cv">
                    {fmtDur(snap.analysis.duration_s)}
                  </span>
                </div>
                <div class="card">
                  <span class="cl">{t('full.full-big-a.log.card.airborne')}</span><span class="cv">
                    {fmtDur(snap.analysis.flight.airborne_s)}
                  </span>
                </div>
                <div class="card">
                  <span class="cl">{t('full.full-big-a.log.card.maxAlt')}</span><span class="cv">
                    {fmtNum(snap.analysis.flight.max_alt_m, 'm')}
                  </span>
                </div>
                <div class="card">
                  <span class="cl">{t('full.full-big-a.log.card.maxSpeed')}</span><span class="cv">
                    {fmtNum(snap.analysis.flight.max_speed_ms, 'm/s')}
                  </span>
                </div>
                <div class="card">
                  <span class="cl">{t('full.full-big-a.log.card.distance')}</span><span class="cv">
                    {fmtNum(snap.analysis.flight.distance_m, 'm')}
                  </span>
                </div>
              </div>

              {#if snap.analysis.flight.modes.length > 0}
                <div class="sec">
                  <div class="slabel">
                    {t('full.full-big-a.log.modes.title', { n: snap.analysis.flight.modes.length })}
                  </div>
                  <div class="modes">
                    {#each snap.analysis.flight.modes as m, i (i)}
                      {#if m.time_us && snap.kind === 'dataflash'}
                        <button
                          class="tb mode"
                          onclick={() => locateEvent(m.time_us!, m.name)}
                          title={t('full.full-big-a.log.modes.locateTitle')}
                        >
                          {m.t_s.toFixed(1)}s <b>{m.name}</b>
                        </button>
                      {:else}
                        <span class="mode">{m.t_s.toFixed(1)}s <b>{m.name}</b></span>
                      {/if}
                    {/each}
                  </div>
                </div>
              {/if}

              <details class="sec">
                <summary class="slabel">
                  {t('full.full-big-a.log.checks.title', { n: snap.analysis.checks.length })}
                </summary>
                {#if snap.analysis.checks.length === 0}
                  <div class="dim">{t('full.full-big-a.log.checks.empty')}</div>
                {/if}
                {#each snap.analysis.checks as c, i (i)}
                  <div class="check">
                    <span class={lvClass(c.level)}>{c.level}</span>
                    <b>{c.name}</b>
                    <span class="ctext">{c.detail}</span>
                  </div>
                {/each}
              </details>

              <div class="sec grow2">
                <div class="slabel">{t('full.full-big-a.log.events.title')}</div>
                {#if snap.analysis.events.length === 0}
                  <div class="dim">{t('full.full-big-a.log.events.empty')}</div>
                {:else}
                  <LogEventFilter
                    bind:filter={eventFilter}
                    count={filteredEvents.length}
                    total={snap.analysis.events.length}
                  />
                  {#if filteredEvents.length === 0}<div class="dim">{t('full.full-big-a.log.events.noMatch')}</div>{/if}
                {/if}
                <div class="events">
                  {#each filteredEvents as e, i (i)}
                    {#snippet eventText()}
                      <span class="et">{e.t_s.toFixed(1)}s</span>
                      <span class={lvClass(e.level)}>{e.level}</span>
                      <span class="etext">{e.text}</span>
                    {/snippet}
                    {#if e.time_us && snap.kind === 'dataflash'}
                      <button
                        class="tb ev"
                        onclick={() => locateEvent(e.time_us!, e.text)}
                        aria-label={t('full.full-big-a.log.events.locateAria', { text: e.text })}
                      >
                        {@render eventText()}
                      </button>
                    {:else}
                      <div class="ev">{@render eventText()}</div>
                    {/if}
                  {/each}
                </div>
              </div>

              {#if snap.analysis.notes.length > 0}
                <div class="sec">
                  <div class="slabel">{t('full.full-big-a.log.notes.title')}</div>
                  {#each snap.analysis.notes as n, i (i)}
                    <div class="note2">· {n}</div>
                  {/each}
                </div>
              {/if}
            {/if}
          </div>
        {/if}
      {/if}
      <!--
        canvas **必须常驻**：它一旦被 #if 销毁重建，createLogPlot 里那个 handle
        仍然指着一个已经脱离文档的旧 canvas —— 现象是「切到分析再切回来，
        曲线还在画（画在看不见的旧 canvas 上），但框选/缩放全都没反应」。
        所以用 CSS 隐藏而不是条件渲染。
      -->
      <div class="plotwrap" class:compact={!fieldsOpen} class:hidden={showAnalysis || tab === 'analysis'}>
        {#if eventFocus}
          <div class="fields">
            <span class="flabel" role="status">
              {t('full.full-big-a.log.locate.position', {
                time: (eventFocus.timeUs / 1e6).toFixed(2),
                label: eventFocus.label
              })}
            </span>
            <button
              class="tb"
              onclick={() => {
                showAnalysis = true;
                tab = 'files';
              }}
            >
              {t('full.full-big-a.log.locate.back')}
            </button>
            <button
              class="tb"
              onclick={() => {
                clearLogEventFocus();
                refresh();
                plot?.reset();
              }}
            >
              {t('full.full-big-a.log.locate.clear')}
            </button>
          </div>
        {/if}
        {#if snap.path}
          {#key lastOpenedRevision}
            <LogMeasure
              bind:this={measurement}
              path={snap.path}
              groups={snap.groups}
              zoom={(start, end) => plot?.zoomRange(start, end)}
            />
          {/key}
        {/if}
        <div class="cw"><canvas bind:this={el}></canvas></div>
        {#if snap.groups.length > 0}
          <div class="groups">
            <span class="glabel">{t('full.full-big-a.log.groups.label')}</span>
            {#each snap.groups as g, i (g.msg + '|' + i)}
              <span class="gchip" class:on={i === snap.activeGroup} class:loading={g.loading}>
                <button
                  class="gname"
                  title={t('full.full-big-a.log.groups.selectTitle')}
                  onclick={() => selectGroup(i)}
                >
                  {g.msg}
                </button>
                <span class="gf">{g.fields.join('·')}</span>
                <button class="gx" title={t('full.full-big-a.log.groups.removeTitle')} onclick={() => removeGroupAt(i)}>
                  ×
                </button>
              </span>
            {/each}
            <button class="tb" title={t('full.full-big-a.log.groups.addTitle')} onclick={addCurrentGroup}>
              {t('full.full-big-a.log.groups.add')}
            </button>
          </div>
        {/if}
        {#if snap.msg !== ''}
          <div class="fields">
            <span class="flabel">{t('full.full-big-a.log.fields.msgLabel', { msg: snap.msg })}</span>
            {#each snap.messages.find((m) => m.name === snap.msg)?.fields ?? [] as f (f)}
              <button class="chip" class:on={snap.fields.includes(f)} onclick={() => toggleField(f)}>{f}</button>
            {/each}
            <span class="grow"></span>
            {#if split}<span class="split">{t('full.full-big-a.log.fields.split')}</span>{/if}
            <span class="dim">{viewRange}</span>
          </div>
        {/if}
      </div>
    </div>
  </div>
</div>

<style>
  .lp {
    display: flex;
    flex-direction: column;
    height: 100%;
    min-height: 0;
    font-size: 11px;
    /* 按面板自身宽度判断，不看窗口 */
    container-type: inline-size;
  }
  .bar {
    display: flex;
    align-items: center;
    gap: 6px;
    padding: 3px 6px;
    border-bottom: 1px solid #101a24;
    flex: 0 0 auto;
    flex-wrap: wrap;
  }
  .tb {
    font: inherit;
    font-size: 11px;
    color: #8ea4b5;
    background: #0a1219;
    border: 1px solid #1b2a36;
    border-radius: 3px;
    padding: 2px 8px;
    cursor: pointer;
  }
  .tb:disabled {
    opacity: 0.45;
    cursor: default;
  }
  .tag {
    color: #4aa3ff;
    font-size: 11px;
    max-width: 200px;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  /* 格式徽标：一眼看出这是 ArduPilot / PX4 / tlog */
  .badge {
    font-size: 11px;
    color: #06090d;
    background: #4aa3ff;
    border-radius: 7px;
    padding: 0 6px;
    white-space: nowrap;
  }
  .kv {
    color: #5d7486;
    font-size: 11px;
  }
  .grow {
    flex: 1 1 auto;
  }
  .stat {
    color: #35d07f;
    font-size: 11px;
    font-variant-numeric: tabular-nums;
    white-space: nowrap;
  }
  .note {
    padding: 2px 8px;
    font-size: 11px;
    color: #ffb020;
    background: #1a1205;
    border-bottom: 1px solid #4a3a12;
  }
  .note.err {
    color: #ff6b6b;
    background: #1a0a0a;
    border-color: #4a1212;
  }
  .note.ok {
    color: #35d07f;
    background: #06180f;
    border-color: #12512f;
  }
  .body {
    flex: 1 1 auto;
    min-height: 0;
    display: flex;
  }
  /*
    窄面板改成「上列表 + 下曲线」。
    240px 的侧栏是按文件名长度定的（见 .side 的注释），在 492px 宽的面板里
    它吃掉一半，右侧曲线区只剩 250px —— 曲线面板里连坐标轴都画不开。
  */
  @container (max-width: 700px) {
    .body {
      flex-direction: column;
    }
    .side {
      width: auto;
      min-width: 0;
      max-height: 42%;
      border-right: none;
      border-bottom: 1px solid #101a24;
    }
  }
  .side {
    /*
      240px 是量出来的最小值：
        勾选框 16 + 文件名（bad-truncated.bin 这种 17 字符约 110px）
        + 日期 44 + 大小 40 + 间隙 ≈ 220。
      168px 时文件名被截成 bad-empty_...，而文件名恰恰是用户唯一能辨认的东西。
    */
    width: 240px;
    min-width: 240px;
    flex: 0 0 auto;
    border-right: 1px solid #101a24;
    overflow-y: auto;
    overflow-x: hidden;
    display: flex;
    flex-direction: column;
  }
  .tabs {
    display: flex;
    gap: 1px;
    padding: 2px;
    min-width: 0;
    flex-wrap: nowrap;
    border-bottom: 1px solid #101a24;
    position: sticky;
    top: 0;
    background: #080d13;
    z-index: 1;
  }
  .tab {
    /*
      5 个页签要放进 240px 侧栏（约 224px 内容宽，滚动条还占 16px）：
      flex-basis 0 + min-width 0 让每个页签等分剩余宽度、绝不把最后一个「工具」挤出容器
      （原先 flex:1 1 auto 按内容宽起算，合计 240px > 224px 被横向裁掉）。
    */
    flex: 1 1 0;
    min-width: 0;
    box-sizing: border-box;
    font: inherit;
    font-size: 11px;
    color: #5d7486;
    background: transparent;
    border: 1px solid transparent;
    border-radius: 3px;
    padding: 1px 2px;
    text-align: center;
    cursor: pointer;
  }
  .tab.on {
    color: #35d07f;
    border-color: #1b2a36;
  }
  .rlhead {
    display: flex;
    align-items: center;
    gap: 4px;
    padding: 4px;
  }
  .dl {
    padding: 4px 6px;
    border-bottom: 1px solid #101a24;
    background: #0a1620;
    display: flex;
    flex-direction: column;
    gap: 3px;
  }
  .dlrow {
    display: flex;
    align-items: center;
    gap: 4px;
    font-size: 11px;
    color: #8ea4b5;
  }
  .pbar {
    height: 5px;
    background: #0d1a24;
    border-radius: 3px;
    overflow: hidden;
  }
  .pfill {
    height: 100%;
    background: #35d07f;
    transition: width 120ms linear;
  }
  .item {
    display: flex;
    justify-content: space-between;
    gap: 4px;
    font: inherit;
    font-size: 11px;
    color: #8ea4b5;
    background: transparent;
    border: none;
    border-bottom: 1px solid #0d161e;
    padding: 2px 6px;
    cursor: pointer;
    text-align: left;
  }
  .item:hover {
    background: #0d1822;
  }
  .item.on {
    background: #10202c;
    color: #4aa3ff;
  }
  .nm {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .delbar {
    display: flex;
    align-items: center;
    gap: 5px;
    padding: 3px 6px;
    background: #2a1414;
    border-bottom: 1px solid #4a2020;
    font-size: 11px;
    color: #ff9b9b;
  }
  .delbar .grow {
    flex: 1;
  }
  .tb.danger {
    background: #3a1515;
    color: #ff8c8c;
    border-color: #5a2020;
  }
  .day {
    font-size: 11px;
    color: #4d6373;
    padding: 3px 6px 1px;
    border-bottom: 1px solid #101a24;
  }
  .frow {
    display: flex;
    align-items: center;
    gap: 4px;
    padding-left: 4px;
    min-width: 0;
  }
  /*
    min-width: 0 是关键：flex 子项的默认 min-width 是 auto，
    内容（长文件名）撑不下时不会收缩，而是把整行撑宽——
    表现就是左侧面板被挤成一条、排序按钮竖排。
  */
  .frow .item {
    flex: 1 1 auto;
    min-width: 0;
  }
  .frow .item .nm {
    min-width: 0;
  }
  .confirm {
    padding: 6px;
    background: #2a1414;
    border-top: 1px solid #4a2020;
    display: flex;
    flex-direction: column;
    gap: 4px;
    font-size: 11px;
  }
  .confirm b {
    color: #ff8c8c;
  }
  .confirm .dim {
    font-size: 11px;
    color: #8a6a6a;
    line-height: 1.5;
  }
  .cbtn {
    display: flex;
    align-items: center;
    gap: 6px;
    flex-wrap: wrap;
  }
  .cbtn .days {
    display: flex;
    align-items: center;
    gap: 3px;
    color: #8a6a6a;
  }
  .confirm .err {
    color: #ff8f8f;
    font-size: 11px;
    line-height: 1.5;
  }
  .confirm .ok {
    color: #35d07f;
    font-size: 11px;
  }
  .confirm .faillist {
    color: #d9a0a0;
    font-size: 11px;
    line-height: 1.5;
  }
  .cbtn .days input {
    width: 3.6rem;
    background: #1a0f0f;
    color: #ffd6d6;
    border: 1px solid #4a2020;
    border-radius: 3px;
    padding: 2px 4px;
    font-size: 11px;
  }
  .sortbar {
    display: flex;
    align-items: center;
    gap: 4px;
    padding: 3px 4px;
  }
  .sortbar .dim {
    font-size: 11px;
    color: #5d7486;
  }
  .sortbar .grow {
    flex: 1;
  }
  .tb {
    white-space: nowrap;
    background: #12202c;
    color: #8aa4bb;
    border: 1px solid #24303d;
    border-radius: 3px;
    font-size: 11px;
    padding: 1px 6px;
    cursor: pointer;
  }
  .tb.on {
    background: #1b3550;
    color: #cfe3f5;
    border-color: #2f557f;
  }
  .meta {
    font-size: 11px;
    color: #5d7486;
    font-family: ui-monospace, monospace;
  }
  .sub {
    color: #4d6373;
    flex: 0 0 auto;
  }
  .empty {
    padding: 8px 6px;
    color: #3f5567;
    font-size: 11px;
    line-height: 1.6;
  }
  /* ---- 参数变化页签（log.params.data）---- */
  .psearch {
    width: calc(100% - 12px);
    margin: 4px 6px;
    font: inherit;
    font-size: 11px;
    color: #c8d8e6;
    background: #0a1219;
    border: 1px solid #1b2a36;
    border-radius: 3px;
    padding: 2px 6px;
  }
  .prow {
    padding: 3px 6px;
    border-bottom: 1px solid #0d161e;
    font-size: 11px;
  }
  .ptop {
    display: flex;
    align-items: center;
    gap: 5px;
  }
  .pname {
    color: #9fc3e0;
    font-family: ui-monospace, Menlo, Consolas, monospace;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .pchg {
    margin-left: auto;
    flex: none;
    font-size: 10px;
    color: #ffb020;
    border: 1px solid #4a3a12;
    border-radius: 3px;
    padding: 0 4px;
  }
  .pvals {
    display: flex;
    flex-wrap: wrap;
    align-items: baseline;
    gap: 3px;
    color: #8ea4b5;
    margin-top: 1px;
  }
  .pval.on {
    color: #f0f6fc;
  }
  .parr {
    color: #4a6a82;
  }
  .ptime {
    color: #5d7a91;
    font-size: 10px;
  }

  .main {
    flex: 1 1 auto;
    min-width: 0;
    display: flex;
    flex-direction: column;
  }
  .plotwrap {
    flex: 1 1 auto;
    min-height: 0;
    display: flex;
    flex-direction: column;
  }
  /* 隐藏而不是卸载：canvas 一被重建，画布 handle 就指向旧元素了 */
  .plotwrap.hidden {
    display: none;
  }
  .cw {
    flex: 1 1 auto;
    min-height: 0;
    position: relative;
  }
  canvas {
    display: block;
    width: 100%;
    height: 100%;
    touch-action: none;
    cursor: crosshair;
  }
  .groups {
    flex: 0 0 auto;
    display: flex;
    align-items: center;
    gap: 4px;
    padding: 2px 6px;
    border-top: 1px solid #101a24;
    flex-wrap: wrap;
    max-height: 52px;
    overflow-y: auto;
  }
  .glabel {
    color: #5d7486;
    font-size: 11px;
  }
  .gchip {
    display: inline-flex;
    align-items: center;
    gap: 3px;
    border: 1px solid #1b2a36;
    border-radius: 8px;
    padding: 0 4px 0 2px;
    background: #0a1219;
    font-size: 11px;
  }
  .gchip.on {
    border-color: #4aa3ff;
  }
  /* 等待服务端应答时整组变暗：能看出"这组还没数据"，而不是以为它是平的 */
  .gchip.loading {
    opacity: 0.55;
  }
  .gname {
    font: inherit;
    color: #4aa3ff;
    background: transparent;
    border: none;
    padding: 0 2px;
    cursor: pointer;
  }
  .gf {
    color: #8ea4b5;
    max-width: 160px;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .gx {
    font: inherit;
    color: #8a5a5a;
    background: transparent;
    border: none;
    padding: 0 2px;
    cursor: pointer;
  }
  .gx:hover {
    color: #ff6b6b;
  }
  .addbtn {
    font: inherit;
    font-size: 11px;
    color: #4aa3ff;
    background: #0a1219;
    border: 1px solid #1b2a36;
    border-radius: 3px;
    padding: 0 4px;
    cursor: pointer;
    flex: 0 0 auto;
  }
  .fields {
    flex: 0 0 auto;
    display: flex;
    align-items: center;
    gap: 3px;
    padding: 3px 6px;
    border-top: 1px solid #101a24;
    flex-wrap: wrap;
    max-height: 78px;
    overflow-y: auto;
  }
  .flabel {
    color: #5d7486;
    font-size: 11px;
  }
  .chip {
    font: inherit;
    font-size: 11px;
    color: #5d7486;
    background: #0a1219;
    border: 1px solid #1b2a36;
    border-radius: 8px;
    padding: 0 6px;
    cursor: pointer;
  }
  .chip.on {
    color: #06090d;
    background: #4aa3ff;
    border-color: #4aa3ff;
  }
  .split {
    color: #ffb020;
    font-size: 11px;
  }
  .dim {
    color: #3f5567;
    font-size: 11px;
    font-variant-numeric: tabular-nums;
  }

  /* ---------- 分析视图 ---------- */
  .an {
    flex: 1 1 auto;
    min-height: 0;
    overflow-y: auto;
    padding: 6px 8px;
    display: flex;
    flex-direction: column;
    gap: 6px;
  }
  .anhead {
    display: flex;
    align-items: baseline;
    gap: 6px;
  }
  .fw {
    color: #cfe3f5;
    font-size: 11px;
  }
  .cards {
    display: flex;
    gap: 6px;
    flex-wrap: wrap;
  }
  .card {
    display: flex;
    flex-direction: column;
    gap: 1px;
    background: #0a1219;
    border: 1px solid #1b2a36;
    border-radius: 4px;
    padding: 4px 10px;
    min-width: 84px;
  }
  .cl {
    color: #5d7486;
    font-size: 11px;
  }
  .cv {
    color: #35d07f;
    font-size: 13px;
    font-variant-numeric: tabular-nums;
  }
  .sec {
    display: flex;
    flex-direction: column;
    gap: 2px;
  }
  /* 事件区吃掉剩余高度：它是用户会往下滚动找东西的那一块 */
  .sec.grow2 {
    flex: 1 1 auto;
    min-height: 90px;
  }
  .slabel {
    color: #5d7486;
    font-size: 11px;
    border-bottom: 1px solid #101a24;
    padding-bottom: 1px;
  }
  .modes {
    display: flex;
    flex-wrap: wrap;
    gap: 4px 10px;
    padding: 2px 0;
  }
  .mode {
    color: #6d8496;
    font-size: 11px;
    font-variant-numeric: tabular-nums;
  }
  .mode b {
    color: #cfe3f5;
  }
  .check {
    display: flex;
    align-items: baseline;
    gap: 6px;
    font-size: 11px;
    color: #8ea4b5;
  }
  .check b {
    color: #cfe3f5;
    flex: 0 0 auto;
  }
  .ctext {
    color: #8ea4b5;
    word-break: break-all;
  }
  .events {
    flex: 1 1 auto;
    min-height: 0;
    overflow-y: auto;
    display: flex;
    flex-direction: column;
    gap: 1px;
    max-height: 100%;
  }
  .ev {
    display: flex;
    gap: 6px;
    font-size: 11px;
    line-height: 1.5;
  }
  button.ev {
    text-align: left;
  }
  button.ev:hover,
  button.mode:hover {
    border-color: #58a892;
  }
  .et {
    color: #4d6373;
    font-variant-numeric: tabular-nums;
    flex: 0 0 46px;
    text-align: right;
  }
  .etext {
    color: #8ea4b5;
    word-break: break-all;
  }
  .lv-info {
    flex: 0 0 40px;
    color: #5d7486;
    font-size: 11px;
  }
  .lv-warn {
    flex: 0 0 40px;
    color: #ffb020;
    font-size: 11px;
  }
  .lv-error {
    flex: 0 0 40px;
    color: #ff6b6b;
    font-size: 11px;
  }
  .note2 {
    color: #5d7486;
    font-size: 11px;
    line-height: 1.6;
  }
  /* 5 个页签（机载/文件/消息/参数/工具）挤在 240px 里：禁止 CJK 逐字换行 */
  .tabs .tab {
    white-space: nowrap;
  }

  /* ---------- 原生分析工具页签 ---------- */
  .analysis-side {
    display: flex;
    flex-direction: column;
    min-height: 0;
    flex: 1 1 auto;
    padding: 6px;
    gap: 5px;
  }
  .analysis-status {
    flex: 0 0 auto;
    display: flex;
    align-items: center;
    gap: 10px;
    padding: 0 4px;
    font-size: 10px;
    color: #8ea4b5;
  }
  .analysis-status span {
    display: inline-flex;
    align-items: center;
    gap: 4px;
  }
  .analysis-status i {
    width: 5px;
    height: 5px;
    border-radius: 50%;
    display: inline-block;
  }
  .as-ready i {
    background: #35d07f;
  }
  .as-planned i {
    background: #9c8253;
  }
  .analysis-tip {
    flex: 0 0 auto;
    color: #5d7486;
    font-size: 10px;
    line-height: 1.55;
    padding: 0 4px 2px;
  }
  .analysis-list {
    flex: 1 1 auto;
    min-height: 0;
    overflow-y: auto;
    padding-bottom: 8px;
  }
  .analysis-list .empty {
    padding: 8px 4px;
    line-height: 1.7;
  }
  .aitem.planned .anm {
    color: #8a9aa9;
  }
  .aitem.planned.on .anm {
    color: #e6eef7;
  }
  .agroup {
    margin-top: 5px;
  }
  .agtitle {
    color: #5d7486;
    font-size: 10px;
    letter-spacing: 0.06em;
    padding: 3px 5px;
  }
  .aitem {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 4px;
    width: 100%;
    text-align: left;
    font: inherit;
    font-size: 11px;
    color: #a9bbc9;
    background: transparent;
    border: 1px solid transparent;
    border-radius: 4px;
    padding: 4px 6px;
    cursor: pointer;
    line-height: 1.45;
  }
  .aitem:hover {
    background: #0f1c27;
    color: #e6eef7;
  }
  .aitem.on {
    background: #10283c;
    border-color: #23557d;
    color: #ffffff;
  }
  .anm {
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .aphase {
    flex: 0 0 auto;
    font-size: 9px;
    color: #9c8253;
    background: #1a1307;
    border: 1px solid #38290f;
    border-radius: 3px;
    padding: 0 3px;
  }
  .aitem.on .aphase {
    color: #e3b96e;
    border-color: #5c451b;
  }

  /* ---------- 文件页：ArduPilot 日志 / PX4 日志 两个固件页签（合并本机日志目录 + QGroundControl/Logs） ---------- */
  .fwtabs {
    display: flex;
    gap: 3px;
    padding: 4px 6px 2px;
    flex: 0 0 auto;
    min-width: 0;
  }
  .fwtab {
    flex: 1 1 0;
    min-width: 0;
    display: inline-flex;
    align-items: center;
    justify-content: center;
    gap: 3px;
    font: inherit;
    font-size: 10.5px;
    color: #8ea4b5;
    background: #0a1219;
    border: 1px solid #1b2a36;
    border-radius: 3px;
    padding: 2px 3px;
    cursor: pointer;
    white-space: nowrap;
    text-align: center;
  }
  .fwtab:hover {
    color: #dbe2ee;
    border-color: #2f6fa8;
  }
  .fwtab.on {
    color: #cfe3f5;
    background: #10283c;
    border-color: #2f557f;
    font-weight: 600;
  }
  .fwcount {
    flex: 0 0 auto;
    font-size: 9px;
    line-height: 1.5;
    padding: 0 3px;
    border-radius: 7px;
    background: #0a1620;
    border: 1px solid #1b2a36;
    color: #8ea4b5;
    font-weight: 400;
  }
  .fwtab.on .fwcount {
    color: #9fd0ff;
    border-color: #2f557f;
  }
  .listnote {
    margin: 3px 6px 0;
  }
  .qitem {
    flex-direction: column;
    align-items: stretch;
    gap: 1px;
    padding: 3px 6px;
    width: 100%;
  }
  .qtop {
    display: flex;
    align-items: center;
    gap: 4px;
    min-width: 0;
  }
  .qtop .nm {
    flex: 0 1 auto;
    color: #c9d5e1;
  }
  .qitem.on .nm {
    color: #9fd0ff;
    font-weight: 600;
  }
  .qmeta {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 4px;
  }
  .qbadge {
    flex: 0 0 auto;
    font-size: 8.5px;
    line-height: 1.6;
    padding: 0 3px;
    border-radius: 3px;
    border: 1px solid #1b2a36;
    white-space: nowrap;
    color: #8ea4b5;
    background: #0a1219;
  }
  .qbadge.ulg {
    color: #4fd68b;
    background: #0a1d14;
    border-color: #1b4a31;
  }
  .qbadge.bin {
    color: #e3b96e;
    background: #1a1307;
    border-color: #5c451b;
  }
  .qbadge.other {
    color: #8ea4b5;
    background: #0a1219;
    border-color: #1b2a36;
  }
  .catrow {
    padding-left: 4px;
    padding-right: 4px;
  }
  .catrow .pickbox {
    flex: 0 0 auto;
    margin: 0 2px 0 0;
  }
  .hiddenbar {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 6px;
    margin: 4px 6px;
    padding: 4px 6px;
    font-size: 10px;
    color: #8ea4b5;
    background: #0a1620;
    border: 1px solid #1b2a36;
    border-radius: 3px;
  }
  .otherfiles {
    margin: 4px 6px 8px;
    border: 1px solid #1b2a36;
    border-radius: 3px;
    background: #0a1219;
  }
  .otherfiles > summary {
    cursor: pointer;
    padding: 4px 6px;
    font-size: 10.5px;
    color: #8ea4b5;
    user-select: none;
  }
  .otherfiles[open] > summary {
    border-bottom: 1px solid #101a24;
    color: #c9d5e1;
  }
  .otherfiles .catrow {
    padding: 0 2px;
  }
  .otherfiles .qitem {
    padding: 3px 4px;
  }
  .removebox {
    background: #141c25;
    border-top-color: #2a3d50;
  }
  .removebox b {
    color: #c9d5e1;
  }
  .removebox .dim {
    color: #8ea4b5;
  }
  .removebox .dim.small {
    font-size: 10px;
    line-height: 1.5;
  }
  .removebox .removeopt {
    width: 100%;
    text-align: left;
    padding: 4px 8px;
    font-size: 11px;
  }
  .removebox .cbtn {
    justify-content: flex-end;
  }
  .analysis-status {
    flex-wrap: wrap;
    row-gap: 2px;
  }
  .as-match {
    flex: 1 1 100%;
    color: #c9d5e1;
    font-weight: 600;
    line-height: 1.5;
  }
  .remote-filter {
    display: flex;
    gap: 6px;
    padding: 4px;
  }
  .remote-filter .flt {
    min-width: 0;
    max-width: none;
    flex: 1;
    padding: 4px;
    font-size: 12px;
  }
  .flt {
    padding: 1px 3px;
    border: 1px solid #24303d;
    border-radius: 3px;
    background: #0b141c;
    color: #c9d7e2;
    font-size: 10px;
    max-width: 78px;
  }
  .rninp {
    flex: 1 1 140px;
    min-width: 120px;
    padding: 2px 6px;
    border: 1px solid #2b4a63;
    border-radius: 3px;
    background: #0b141c;
    color: #eaf4ff;
    font-size: 11px;
  }
  .dragmask {
    position: sticky;
    top: 0;
    z-index: 3;
    padding: 6px 8px;
    border: 1px dashed #3d8fbf;
    border-radius: 4px;
    background: #0d2230;
    color: #7fd3ff;
    text-align: center;
    font-size: 11px;
  }

  .list-toggle {
    display: none;
  }
  @media (orientation: landscape) and (pointer: coarse) {
    .list-toggle {
      display: block;
    }
    .reading .side,
    .compact .groups,
    .compact .cw ~ .fields {
      display: none;
    }
    .lp .body {
      flex-direction: row;
    }
    .lp .side {
      width: min(320px, 48%);
      min-width: 0;
      max-height: none;
    }
    .sortbar {
      flex-wrap: wrap;
    }
    .bar .stat,
    .bar .kv,
    .bar .badge {
      display: none;
    }
    .bar,
    .groups,
    .fields,
    .tabs {
      flex-wrap: nowrap;
      overflow-x: auto;
      overflow-y: hidden;
      white-space: nowrap;
      flex-shrink: 0;
      padding: 1px 3px;
    }
    .bar > *,
    .groups > *,
    .fields > *,
    .tabs > * {
      flex-shrink: 0;
    }
    .bar .tag {
      flex: 1;
      min-width: 0;
    }
    .flabel {
      max-width: 38%;
      overflow: hidden;
      text-overflow: ellipsis;
    }
  }
</style>
