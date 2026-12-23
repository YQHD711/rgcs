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
    STATUS_LABEL,
    analysisStatus,
    buildAnalysisGroups,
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
  let listNote = $state('');
  let listNoteTimer = 0;
  function flashListNote(text: string): void {
    listNote = text;
    window.clearTimeout(listNoteTimer);
    listNoteTimer = window.setTimeout(() => {
      if (listNote === text) listNote = '';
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
  let renameError = $state('');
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
      flashListNote('已导入 ' + okFiles.length + ' 个文件');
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
    flashListNote('开始导出 ' + entries.length + ' 个文件（若浏览器拦截多文件下载，请允许或逐个下载）');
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
      renameError = '文件名不能为空';
      return;
    }
    if (to.includes('/') || to.includes('\\') || to.includes('..')) {
      renameError = '文件名不能包含路径分隔符或 ..';
      return;
    }
    if (to === renameFrom) {
      renameOpen = false;
      return;
    }
    const from = renameFrom;
    renameOpen = false;
    renameError = '';
    if (!renameLog(from, to)) renameError = '发送重命名请求失败';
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
      '已从列表移除 ' +
        n +
        ' 条（磁盘文件保留）；可在列表底部「恢复显示」。' +
        (closesCurrent ? ' 当前打开的日志已关闭。' : '')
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
    flashListNote('已请求删除 ' + n + ' 个磁盘文件…');
    refresh();
  }

  /** 恢复显示：清空隐藏集合（连同旧文件残留的 hiddenKey 一并清掉）。 */
  function restoreHidden(): void {
    hiddenKeys.clear();
    saveHiddenKeys([]);
    picked.clear();
    flashListNote('已恢复显示全部已移除的日志。');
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
  const matchedTools = $derived(toolsForLogKind(ANALYSIS_TOOLS, snap.kind));
  const analysisGroups = $derived(buildAnalysisGroups(matchedTools, analysisSearch));
  const matchedReady = $derived(matchedTools.filter((t) => analysisStatus(t.phase) === 'ready').length);
  const matchedPlanned = $derived(matchedTools.length - matchedReady);
  const analysisMatchText = $derived.by(() => {
    if (snap.kind === 'ulog' || snap.kind === 'dataflash') {
      return '当前日志：' + logKindLabel(snap.kind) + ' · 已匹配 ' + matchedTools.length + ' 个工具';
    }
    if (snap.kind === '') return '未打开日志 · 显示全部 ' + matchedTools.length + ' 个工具';
    return '当前日志：' + logKindLabel(snap.kind) + ' · 显示全部 ' + matchedTools.length + ' 个工具';
  });
  const analysisTipText = $derived.by(() => {
    if (snap.kind === 'ulog') {
      return '当前是 PX4 ULog：已自动匹配并选中「PX4 飞行回顾」；只支持 DataFlash 的 AP 工具已隐藏。打开 .bin 日志会自动切回 AP 工具。';
    }
    if (snap.kind === 'dataflash') {
      return (
        '当前是 ArduPilot DataFlash：已匹配 ' +
        matchedTools.length +
        ' 个 AP 工具（「PX4 飞行回顾」仅支持 .ulg，已隐藏）；打开 .ulg 会自动切到 PX4 飞行回顾。'
      );
    }
    return (
      '未打开日志或其它格式：显示全部 ' + ANALYSIS_TOOLS.length + ' 个工具；打开 .bin / .ulg 后自动匹配并选中对应工具。'
    );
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
  const cleanInputError = $derived(
    cleanDays.trim() === ''
      ? '请输入保留天数（1–3650 的整数）'
      : cleanInputDays === null
        ? '保留天数必须是 1–3650 的整数'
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
      .join('、') + (cleanList.length > 3 ? ' 等' : '')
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
      flashListNote('已重命名：' + logState.renamed);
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
    if (kind === 'tlog') return 'MAVLink tlog' + (autopilot === 'ArduPilot' ? '（ArduPilot）' : '');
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
        {listOpen ? '收起列表' : '列表'}
      </button>
      {#if !showAnalysis && tab !== 'analysis' && snap.groups.length}
        <button
          class="tb list-toggle"
          class:on={fieldsOpen}
          aria-expanded={fieldsOpen}
          onclick={() => (fieldsOpen = !fieldsOpen)}
        >
          曲线字段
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
      刷新
    </button>
    <button
      class="tb"
      onclick={() => fileEl?.click()}
      disabled={importing}
      title="把本地日志复制到本机日志库；自动识别 ArduPilot/PX4 并打开"
    >
      {importing ? '导入中…' : '导入'}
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
        关闭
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
          ? 'PX4 飞行回顾：总览 / 自动检查 / 姿态·高度·速度·电池·执行器·振动·EKF·GPS·RC·CPU 曲线（.ulg 自动匹配）'
          : '飞行概要：时长 / 高度 / 速度 / 里程 / 模式 / 检查 / 事件（.bin DataFlash 自动匹配；其它格式也可用）'}
      >
        分析
      </button>
      <button
        class="tb"
        class:on={snap.mapLinked}
        onclick={() => {
          setMapLinked(!snap.mapLinked);
          refresh();
        }}
        title="框选曲线后地图只显示那一段航迹（时间联动）；关掉则地图始终显示整段"
      >
        地图联动
      </button>
      <span class="kv">
        {snap.records} 记录 · {snap.kinds} 类 · {snap.paramCount} 参数 · 解析 {snap.parseMs} ms
      </span>
    {/if}
    <span class="grow"></span>
    <span class="stat">{fps} fps · {drawMs} ms · {shownPoints} 点{snap.downsampled ? '（已抽稀）' : ''}</span>
  </div>

  {#if snap.truncated}
    <div class="note">末尾有掉电截断（truncated_tail）—— 这是日志文件正常的结束方式，不是解析失败。</div>
  {/if}
  {#if snap.error !== ''}
    <div class="note err">{snap.error}</div>
  {:else if !snap.available}
    <div class="note">没有连接：日志通道需要 gcsd 在运行（并且启动时带 --log-dir，默认 data/logs）。</div>
  {/if}

  <div class="body">
    <div
      class="side"
      role="region"
      aria-label="日志文件列表（可拖入日志文件导入）"
      ondragenter={onDragEnter}
      ondragover={onDragOver}
      ondragleave={onDragLeave}
      ondrop={onDrop}
    >
      <div class="tabs">
        <button class="tab" class:on={tab === 'remote'} onclick={openRemoteTab}>机载</button>
        <button class="tab" class:on={tab === 'files'} onclick={() => (tab = 'files')}>文件</button>
        <button class="tab" class:on={tab === 'msgs'} onclick={openMsgsTab}>消息</button>
        <button class="tab" class:on={tab === 'params'} onclick={openParamsTab}>参数</button>
        <button
          class="tab"
          class:on={tab === 'analysis'}
          title="原生分析工具：已上线 {ANALYSIS_READY_COUNT} 个 · 规划中 {ANALYSIS_PLANNED_COUNT} 个（日志复盘 / 调校与滤波 / 规划与检查）"
          onclick={openAnalysisTab}
        >
          工具
        </button>
      </div>

      {#snippet catalogRow(e: CatalogEntry)}
        <div class="frow catrow">
          <input
            type="checkbox"
            class="pickbox"
            checked={picked.has(e.key)}
            aria-label={'选择 ' + e.name}
            title="选中后可移除 / 删除"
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
              (e.source === 'qgc' ? 'QGroundControl/Logs' : '本机日志目录')}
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
            {snap.remote.loading ? '读取中…' : '列出机载日志'}
          </button>
          {#if snap.remote.entries.length > 0}
            <span class="dim">{remoteRows.length} / {snap.remote.entries.length} 份</span>
          {/if}
        </div>

        {#if snap.downloadCount > 1}
          <div class="note" role="status">
            批量下载 · 已完成 {snap.downloadCount - snap.queue.length} / {snap.downloadCount} 份
          </div>
        {/if}
        {#if downloading}
          <div class="dl">
            <div class="dlrow">
              <span>#{snap.download.id} 下载中</span>
              <span class="grow"></span>
              <button class="tb danger" onclick={() => cancelRemoteDownload()}>
                {snap.queue.length > 1 ? '取消队列' : '取消'}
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
              <span class="nm" title={snap.download.name}>已下载 {snap.download.name}</span>
              <span class="grow"></span>
              <button
                class="tb"
                disabled={snap.loading || !snap.download.name}
                onclick={() => openCatalogEntry({ source: 'app', name: snap.download.name })}
              >
                {snap.loading ? '正在打开…' : '打开分析'}
              </button>
            </div>
          </div>
        {:else if snap.download.state === 'error'}
          <div class="note err">#{snap.download.id} 下载失败：{snap.download.message}</div>
          {#if snap.queue.length}
            <button class="tb" disabled={remoteBusy} onclick={() => downloadLogs(snap.queue)}>
              重试未完成的 {snap.queue.length} 份
            </button>
          {/if}
        {:else if snap.download.state === 'cancelled'}
          <div class="note">已取消下载</div>
        {/if}

        {#if snap.remote.erasing !== -1}
          <div class="note">正在等飞控确认删除 #{snap.remote.erasing}…</div>
        {:else if snap.remote.erased !== -1}
          <div class="note ok">已从飞控删除 #{snap.remote.erased}</div>
        {/if}
        {#if snap.remote.error !== ''}
          <div class="note err">机载日志：{snap.remote.error}</div>
        {/if}

        {#if eraseTarget !== null}
          <div class="delbar">
            <span>
              删除机载日志 #{eraseTarget.id}（{formatBytes(eraseTarget.size)}{eraseTarget.time_utc > 0
                ? ' · ' + fmtDate(eraseTarget.time_utc)
                : ''}）？飞控上删掉后不可恢复。
            </span>
            <span class="grow"></span>
            <button class="tb" onclick={() => (confirmEraseId = -1)}>取消</button>
            <button
              class="tb danger"
              disabled={remoteBusy}
              onclick={() => {
                requestRemoteErase(eraseTarget.id);
                confirmEraseId = -1;
                refresh();
              }}
            >
              确认删除
            </button>
          </div>
        {/if}

        {#if !snap.remote.complete && snap.remote.entries.length > 0}
          <div class="note">列表不完整（飞控没有回全部条目，可能超时）——能看到的这份就是全部。</div>
        {/if}
        {#if snap.remote.entries.length === 0}
          <div class="empty">
            点「列出机载日志」向飞控要列表。下载下来的文件直接进日志目录， 出现在「文件」页签里，不用再拷来拷去。
          </div>
        {/if}
        {#if snap.remote.entries.length > 0}
          <div class="remote-filter">
            <input
              class="flt"
              type="search"
              placeholder="搜索编号"
              aria-label="搜索机载日志编号"
              bind:value={remoteQuery}
            />
            <select class="flt" bind:value={remoteOrder} aria-label="机载日志排序">
              <option value="original">原始顺序</option>
              <option value="newest">最新优先</option>
              <option value="oldest">最早优先</option>
              <option value="largest">最大优先</option>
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
                {selectedLogs.length === remoteRows.length ? '清空' : '全选当前'}
              </button>
              <button
                class="tb"
                disabled={remoteBusy || !selectedLogs.length}
                onclick={() => downloadLogs(selectedLogs.map((e) => e.id))}
              >
                下载 {selectedLogs.length} 份 · {formatBytes(selectedLogs.reduce((n, e) => n + e.size, 0))}
              </button>
            </div>
          {/if}
          {#if !remoteRows.length}<div class="empty">没有匹配的日志编号</div>{/if}
        {/if}
        {#each remoteRows as e (e.id)}
          <div class="frow">
            <input
              type="checkbox"
              aria-label={'选择机载日志 #' + e.id}
              value={e.id}
              bind:group={checkedLogs}
              disabled={remoteBusy}
            />
            <button class="item" disabled={remoteBusy} onclick={() => downloadLogs([e.id])}>
              <span class="nm">#{e.id}{e.last ? ' ·最新' : ''}</span>
              <span class="meta">{e.time_utc > 0 ? fmtDate(e.time_utc) : '无对时'}</span>
              <span class="sub">{formatBytes(e.size)}</span>
            </button>
            <button
              class="tb danger"
              title="删除飞控上的这份日志（不可撤销）"
              disabled={remoteBusy}
              onclick={() => (confirmEraseId = e.id)}
            >
              删
            </button>
          </div>
        {/each}
      {:else if tab === 'files'}
        {#if dragging}
          <div class="dragmask">松开鼠标导入日志文件（.bin / .ulg / .tlog / .mcap）</div>
        {/if}
        <div class="fwtabs" role="tablist" aria-label="按固件分类的日志列表">
          <button
            type="button"
            role="tab"
            class="fwtab"
            class:on={firmware === 'ap'}
            data-fw="ap"
            aria-selected={firmware === 'ap'}
            onclick={() => setFirmware('ap')}
          >
            ArduPilot 日志 <span class="fwcount">{apEntries.length}</span>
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
            PX4 日志 <span class="fwcount">{px4Entries.length}</span>
          </button>
        </div>
        <div class="sortbar">
          <span class="dim">共 {fwEntries.length} 条 · {formatBytes(fwBytes)}</span>
          <span class="grow"></span>
          <select class="flt" bind:value={filterDays} title="按修改时间筛选" aria-label="按修改时间筛选">
            <option value={0}>全部时间</option>
            <option value={7}>近 7 天</option>
            <option value={30}>近 30 天</option>
            <option value={90}>近 90 天</option>
          </select>
          <select class="flt" bind:value={filterSize} title="按文件大小筛选" aria-label="按文件大小筛选">
            <option value={0}>全部大小</option>
            <option value={102400}>≥ 100 KB</option>
            <option value={1048576}>≥ 1 MB</option>
            <option value={10485760}>≥ 10 MB</option>
          </select>
          <button class="tb" class:on={sortBy === 'mtime'} title="按修改时间" onclick={() => (sortBy = 'mtime')}>
            时
          </button>
          <button class="tb" class:on={sortBy === 'size'} title="按文件大小" onclick={() => (sortBy = 'size')}>
            大
          </button>
          <button class="tb" class:on={sortBy === 'name'} title="按文件名" onclick={() => (sortBy = 'name')}>
            名
          </button>
          <button
            class="tb"
            title="按保留天数清理本机日志目录中的旧日志（先预览再确认；QGroundControl/Logs 不受影响）"
            onclick={openClean}
          >
            清
          </button>
        </div>
        {#if listNote !== ''}
          <div class="note ok listnote">{listNote}</div>
        {/if}
        {#if picked.size > 0}
          <div class="delbar">
            <span>已选 {picked.size} 条 · {formatBytes(pickedBytes)}</span>
            <span class="grow"></span>
            <button class="tb" onclick={() => picked.clear()}>清空选择</button>
            <button
              class="tb"
              type="button"
              title="逐个下载所选日志（若浏览器拦截多文件下载，请允许或逐个下载）"
              onclick={exportSelected}
            >
              导出所选
            </button>
            {#if pickedAppNames.length === 1 && !pickedHasCurrent}
              <button class="tb" type="button" onclick={() => startRename(pickedAppNames[0]!)}>重命名…</button>
            {/if}
            <button
              class="tb danger"
              onclick={() => {
                cleanOpen = false;
                removeOpen = true;
              }}
            >
              移除…
            </button>
          </div>
        {/if}
        {#if renameOpen}
          <div class="confirm">
            <b>重命名日志</b>
            <input
              class="rninp"
              type="text"
              bind:value={renameDraft}
              aria-label="新文件名"
              onkeydown={(e) => {
                if (e.key === 'Enter') confirmRename();
                if (e.key === 'Escape') {
                  renameOpen = false;
                  renameError = '';
                }
              }}
            />
            <div class="dim small">
              只能改文件名，不能改扩展名（.bin / .ulg / .tlog / .mcap）；正在解析的日志需先关闭。
            </div>
            {#if renameError !== ''}<span class="err">{renameError}</span>{/if}
            <div class="cbtn">
              <button class="tb" type="button" onclick={confirmRename}>确定</button>
              <button
                class="tb"
                type="button"
                onclick={() => {
                  renameOpen = false;
                  renameError = '';
                }}
              >
                取消
              </button>
            </div>
          </div>
        {/if}
        {#if cleanOpen}
          <div class="confirm">
            <b>清理旧日志</b>
            <span class="dim">
              **没有垃圾桶，删了就没了。** 仅清理本机日志目录（QGroundControl/Logs 不受影响）；只清 .bin / .ulg / .tlog
              / .mcap；正在解析的文件不动。
            </span>
            <div class="cbtn">
              <label class="days">
                保留
                <input
                  type="number"
                  min="1"
                  max="3650"
                  value={cleanDays}
                  disabled={snap.clean.loading}
                  oninput={(e) => onCleanDaysInput(e.currentTarget.value)}
                  title="只删除修改时间早于「今天 - N 天」的日志"
                />
                天
              </label>
              <button class="tb" disabled={snap.clean.loading || cleanInputDays === null} onclick={previewClean}>
                预览
              </button>
              <button class="tb danger" disabled={!cleanReady} onclick={doClean}>
                清理 {cleanList.length} 个
              </button>
              <button class="tb" onclick={() => (cleanOpen = false)}>
                {snap.clean.dryRun ? '取消' : '关闭'}
              </button>
            </div>
            {#if snap.clean.loading}
              <span class="dim">{snap.clean.dryRun ? '正在检查…' : '正在清理…'}</span>
            {:else}
              {#if cleanInputError !== ''}
                <span class="err">{cleanInputError}</span>
              {:else if snap.clean.dryRun && !cleanDaysMatch}
                <span class="err">保留天数已修改，需重新预览后才能清理。</span>
              {/if}
              {#if snap.clean.error !== ''}
                <span class="err">{snap.clean.error}</span>
              {/if}
              {#if snap.clean.dryRun && snap.clean.error === '' && cleanDaysMatch && cleanList.length > 0}
                <span class="dim">
                  {cleanNames} · 共 {formatBytes(cleanBytes)}（早于 {snap.clean.days} 天）
                </span>
              {:else if snap.clean.dryRun && snap.clean.error === '' && cleanInputError === '' && cleanList.length === 0}
                <span class="dim">没有超过 {snap.clean.days} 天的日志。</span>
              {/if}
              {#if !snap.clean.dryRun}
                {#if snap.clean.failed.length > 0}
                  <!-- 部分失败：clean.error 已给出「删了 N 个，失败 M 个：原因」摘要，这里再逐条列出失败文件 -->
                  <div class="faillist">
                    {#each snap.clean.failed as f, i (i)}
                      <div>· {f.name}：{f.reason || '原因未知'}</div>
                    {/each}
                  </div>
                {:else if snap.clean.error === '' && snap.clean.removed > 0}
                  <span class="ok">
                    已删除 {snap.clean.removed} 个旧日志，释放 {formatBytes(snap.clean.freed)}
                  </span>
                {:else if snap.clean.error === ''}
                  <span class="dim">清理完成：没有可删除的旧日志。</span>
                {/if}
              {/if}
            {/if}
          </div>
        {/if}
        {#if sortedFwEntries.length === 0}
          <div class="empty">该固件类型下没有日志（已扫描本机日志目录与 QGroundControl/Logs）；可点「导入」添加。</div>
        {:else}
          {#each fwGroups as [day, list] (day)}
            {#if day !== ''}<div class="day">{day}（{list.length}）</div>{/if}
            {#each list as e (e.key)}
              {@render catalogRow(e)}
            {/each}
          {/each}
        {/if}
        {#if hiddenCount > 0}
          <div class="hiddenbar">
            <span>已从列表移除 {hiddenCount} 条（磁盘文件保留）</span>
            <button class="tb" type="button" onclick={restoreHidden}>恢复显示</button>
          </div>
        {/if}
        {#if otherEntries.length > 0}
          <details class="otherfiles">
            <summary>其它文件（{otherEntries.length}）· tlog / mcap / 未识别</summary>
            {#each sortedOtherEntries as e (e.key)}
              {@render catalogRow(e)}
            {/each}
          </details>
        {/if}
        {#if removeOpen}
          <div class="confirm removebox" role="dialog" aria-label="移除所选日志">
            <b>已选 {picked.size} 条 · {formatBytes(pickedBytes)}</b>
            <div class="dim">请选择如何处理所选日志：</div>
            <button type="button" class="tb removeopt" onclick={hideSelectedOnly}>
              仅从列表移除（保留磁盘文件）
            </button>
            <div class="dim small">
              只在本软件列表隐藏；磁盘文件保留。文件大小/修改时间变化后会重新出现；列表底部可「恢复显示」。{pickedHasCurrent
                ? ' 所选包含当前打开的日志：将从列表移除并关闭当前日志。'
                : ''}
            </div>
            <button type="button" class="tb danger removeopt" onclick={deleteSelectedFromDisk}>
              同时删除磁盘文件（不可恢复）
            </button>
            <div class="dim small">
              真正删除磁盘上的原文件（本机日志目录或
              QGroundControl/Logs），不可恢复；当前打开的日志会被拒绝，请先关闭再删。{pickedQgcNames.length > 0
                ? ' 已选中有 ' + pickedQgcNames.length + ' 条位于 QGroundControl/Logs。'
                : ''}
            </div>
            <div class="cbtn">
              <button type="button" class="tb" onclick={() => (removeOpen = false)}>取消</button>
            </div>
          </div>
        {/if}
      {:else if tab === 'params'}
        {#if snap.params.loading && snap.params.list.length === 0}
          <div class="empty">读取参数记录…</div>
        {:else if snap.params.list.length === 0}
          <div class="empty">{snap.params.note || '这份日志里没有参数记录'}</div>
        {:else}
          <div class="sortbar">
            <span class="dim">{snap.params.total} 个参数 · {snap.params.changed} 个改过</span>
            <span class="grow"></span>
            <button
              class="tb"
              class:on={onlyChanged}
              title="只看飞行中变化过的参数"
              onclick={() => (onlyChanged = !onlyChanged)}
            >
              只看改过
            </button>
          </div>
          <input class="psearch" placeholder="搜索参数名…" bind:value={paramFilter} />
          {#if snap.params.note !== ''}
            <div class="note">{snap.params.note}</div>
          {/if}
          {#if filteredParams.length === 0}
            <div class="empty">{onlyChanged ? '没有变化过的参数' : '没有匹配的参数'}</div>
          {/if}
          {#each filteredParams as p (p.name)}
            <div class="prow">
              <div class="ptop">
                <span class="pname">{p.name}</span>
                {#if p.changed}<span class="pchg">改过 {p.points.length - 1} 次</span>{/if}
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
          <div class="empty">先打开一个日志文件</div>
        {/if}
        {#each snap.messages as m (m.name)}
          <div class="frow">
            <button class="item" class:on={snap.msg === m.name} onclick={() => pickMsg(m.name)}>
              <span class="nm">{m.name}</span>
              <span class="sub">{m.count}</span>
            </button>
            <button
              class="addbtn"
              title="把这组字段叠到图上（和当前曲线一起对齐看）"
              onclick={() => addMsgGroup(m.name)}
            >
              ＋
            </button>
          </div>
        {/each}
      {:else if tab === 'analysis'}
        <div class="analysis-side">
          <input
            class="psearch"
            type="search"
            placeholder="筛选分析工具…"
            aria-label="筛选分析工具"
            bind:value={analysisSearch}
          />
          <div class="analysis-status" aria-label="工具状态总览">
            <span class="as-match">{analysisMatchText}</span>
            <span class="as-ready"><i></i>已上线 {matchedReady}</span>
            <span class="as-planned"><i></i>规划中 {matchedPlanned}</span>
          </div>
          <div class="analysis-tip">{analysisTipText}</div>
          <div class="analysis-list">
            {#each analysisGroups as g (g.name)}
              <div class="agroup">
                <div class="agtitle">{g.name}</div>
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
                    {#if analysisStatus(t.phase) === 'planned'}<span class="aphase">{STATUS_LABEL.planned}</span>{/if}
                  </button>
                {/each}
              </div>
            {/each}
            {#if analysisGroups.length === 0}
              <div class="empty">
                没有匹配「{analysisSearch}」的工具。试试名称、英文名或用途关键词（如
                MAGFit、滤波、围栏、日志）；清空筛选可查看当前类型匹配的 {matchedTools.length} 个工具（已上线 {matchedReady}
                · 规划中 {matchedPlanned}）。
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
                {snap.path === '' ? '先打开一个日志文件' : '正在分析…（事件多的日志要几百毫秒）'}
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
                <span class="fw">{snap.analysis.firmware === '' ? '固件版本未知' : snap.analysis.firmware}</span>
                <span class="grow"></span>
                <span class="dim">
                  {snap.analysis.records} 记录 · {snap.analysis.messages} 类 · {snap.analysis.params} 参数
                </span>
              </div>

              <div class="cards">
                <div class="card">
                  <span class="cl">总时长</span><span class="cv">{fmtDur(snap.analysis.duration_s)}</span>
                </div>
                <div class="card">
                  <span class="cl">解锁时长</span><span class="cv">{fmtDur(snap.analysis.flight.airborne_s)}</span>
                </div>
                <div class="card">
                  <span class="cl">最大高度</span><span class="cv">{fmtNum(snap.analysis.flight.max_alt_m, 'm')}</span>
                </div>
                <div class="card">
                  <span class="cl">最大地速</span><span class="cv">
                    {fmtNum(snap.analysis.flight.max_speed_ms, 'm/s')}
                  </span>
                </div>
                <div class="card">
                  <span class="cl">航迹里程</span><span class="cv">{fmtNum(snap.analysis.flight.distance_m, 'm')}</span>
                </div>
              </div>

              {#if snap.analysis.flight.modes.length > 0}
                <div class="sec">
                  <div class="slabel">模式变化（{snap.analysis.flight.modes.length}）</div>
                  <div class="modes">
                    {#each snap.analysis.flight.modes as m, i (i)}
                      {#if m.time_us && snap.kind === 'dataflash'}
                        <button
                          class="tb mode"
                          onclick={() => locateEvent(m.time_us!, m.name)}
                          title="在曲线和地图中定位模式切换"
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
                  完整检查记录（{snap.analysis.checks.length}）
                </summary>
                {#if snap.analysis.checks.length === 0}
                  <div class="dim">暂无检查结果</div>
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
                <div class="slabel">事件</div>
                {#if snap.analysis.events.length === 0}
                  <div class="dim">这份日志没有文本事件</div>
                {:else}
                  <LogEventFilter
                    bind:filter={eventFilter}
                    count={filteredEvents.length}
                    total={snap.analysis.events.length}
                  />
                  {#if filteredEvents.length === 0}<div class="dim">没有符合筛选条件的事件</div>{/if}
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
                        aria-label={'定位事件 ' + e.text}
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
                  <div class="slabel">说明</div>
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
              已定位 {(eventFocus.timeUs / 1e6).toFixed(2)} s · {eventFocus.label}
            </span>
            <button
              class="tb"
              onclick={() => {
                showAnalysis = true;
                tab = 'files';
              }}
            >
              返回事件
            </button>
            <button
              class="tb"
              onclick={() => {
                clearLogEventFocus();
                refresh();
                plot?.reset();
              }}
            >
              清除定位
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
            <span class="glabel">曲线组：</span>
            {#each snap.groups as g, i (g.msg + '|' + i)}
              <span class="gchip" class:on={i === snap.activeGroup} class:loading={g.loading}>
                <button
                  class="gname"
                  title="点这里切到这一组，下面的字段 chip 就是改它的"
                  onclick={() => selectGroup(i)}
                >
                  {g.msg}
                </button>
                <span class="gf">{g.fields.join('·')}</span>
                <button class="gx" title="从图上移除这一组" onclick={() => removeGroupAt(i)}> × </button>
              </span>
            {/each}
            <button class="tb" title="把当前消息的当前字段再叠一组（可跨消息比较）" onclick={addCurrentGroup}>
              ＋ 叠一组
            </button>
          </div>
        {/if}
        {#if snap.msg !== ''}
          <div class="fields">
            <span class="flabel">{snap.msg} 字段：</span>
            {#each snap.messages.find((m) => m.name === snap.msg)?.fields ?? [] as f (f)}
              <button class="chip" class:on={snap.fields.includes(f)} onclick={() => toggleField(f)}>{f}</button>
            {/each}
            <span class="grow"></span>
            {#if split}<span class="split">量纲差距大 · 已分左右轴</span>{/if}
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
