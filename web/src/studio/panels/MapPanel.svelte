<script lang="ts">
  /**
   * 地图面板 + 任务（航点）编辑。
   *
   * 渲染仍在 render/map.ts；这里只负责图源选择、任务工具栏、选中项编辑、上传前 diff 与二次确认。
   *
   * 三条不可省的安全措施（proto/mission.md §7）：
   *   1. **上传前必须先下载**（没下载过就点上传 → 直接拦并给原因）；
   *   2. **上传是整体替换**，不是增量 → 二次确认里写明；
   *   3. 上传完成自动再下载核对（missionFeed 里做）。
   *
   * home（seq=0）：飞控静默丢弃对它的写入（PITFALLS A7），所以这里只读地把它画成 H 图标，
   * 编号从 1 开始，编辑完全不碰它。
   */
  import { onMount } from 'svelte';
  import { downloadBlob } from '../../lib/fileDownload';
  import { createMap, type MapHandle, type PlanEditor } from '../../render/map';
  import { createHud, HUD_CONFIG_DEFAULT } from '../../render/hud';
  import { logState } from '../logFeed';
  import { registerPanelFps } from '../fpsBus';
  import { PROVIDERS, providerById, resolveProvider } from '../../lib/providers';
  import OfflineMap from './OfflineMap.svelte';
  import { rtk } from '../rtkFeed.svelte.ts';
  import { noteMapCenter, noteMapPicked, mapView } from '../mapView.svelte.ts';
  import { startTraffic, stopTraffic, trafficTargets } from '../trafficFeed.ts';
  import {
    clearTileCache,
    formatBytes,
    refreshTileCache,
    tileCacheStats,
    type TileCacheStats
  } from '../../lib/tilesApi';

  /* ---- 上次浏览的位置 ---- */
  //
  // 刷新页面回到北京是纯粹的浪费：现场一天盯的是同一片田，重新拉一屏瓦片
  // 既慢又费流量。存在 localStorage 而不是布局配置里 —— 它是「这台机器的浏览
  // 习惯」，不该跟着分享链接跑到别人车上。
  const VIEW_KEY = 'rgcs.map.view';

  interface SavedView {
    lat: number;
    lon: number;
    z: number;
  }

  function loadView(): SavedView | null {
    try {
      const raw = localStorage.getItem(VIEW_KEY);
      if (raw === null) return null;
      const v = JSON.parse(raw) as Partial<SavedView>;
      if (typeof v.lat !== 'number' || typeof v.lon !== 'number' || typeof v.z !== 'number') return null;
      // 脏数据兜底：经纬度越界或 z 超范围直接当作没有（否则地图会画在空白处）
      if (!Number.isFinite(v.lat) || !Number.isFinite(v.lon)) return null;
      if (Math.abs(v.lat) > 85 || Math.abs(v.lon) > 180) return null;
      if (v.z < 3 || v.z > 21) return null;
      return { lat: v.lat, lon: v.lon, z: v.z };
    } catch {
      return null;
    }
  }

  let viewSaveTimer = 0;
  function saveView(lat: number, lon: number, z: number): void {
    // 拖动时会在每次松手后调用，节流 600 ms 足够（localStorage 是同步写）
    window.clearTimeout(viewSaveTimer);
    viewSaveTimer = window.setTimeout(() => {
      try {
        localStorage.setItem(VIEW_KEY, JSON.stringify({ lat, lon, z }));
      } catch {
        /* 隐私模式/配额满：不影响本次会话 */
      }
    }, 600);
  }
  import { acquireParams, getParamValue } from '../paramsFeed';
  import { sendRawFrame } from '../commandFeed';
  import { guidedState, onGuided, setGuidedPending } from '../guidedFeed';
  import { get, hasSeen } from '../../state/telemetry';
  import { AUTOPILOT_PX4, modeName, readAutopilot } from '../../lib/vehicleMode';
  import { currentVehicleInfo } from '../../lib/vehicleInfo';
  import type { MissionTemplateInfo } from '../../lib/decode';
  import type { PanelProps } from '../registry';
  import {
    ACTION_GROUPS,
    CMD_NAMES,
    FRAME_NAMES,
    addWaypoint,
    pasteWaypoint,
    speedTargets,
    setRouteSpeed,
    type MissionItem,
    canSplitLeg,
    insertMidpoint,
    canUpload,
    clearLocal,
    diffWithRemote,
    missionState,
    moveWaypoint,
    coordsUsed,
    coordRole,
    onMissionResult,
    paramLabels,
    patchWaypoint,
    removeWaypoint,
    reorderWaypoint,
    isRelativeWaypoint,
    setRouteAltitude,
    stepRoute,
    rememberRoute,
    routeHistory,
    fenceCrossings,
    requestDownload,
    requestMissionExport,
    requestMissionImport,
    requestMissionStats,
    requestMissionTemplates,
    requestMissionTemplateApply,
    requestMissionTransform,
    submitUpload,
    type MissionIoFormat
  } from '../missionFeed';
  import SurveyPlanner from './SurveyPlanner.svelte';
  import TerrainProfile from './TerrainProfile.svelte';
  import { checkParam, defaultParams, ruleOf } from '../missionParams';
  import { ROI_COMMAND, ROI_DEFAULT_ALT, findRoiItem, upsertRoi } from '../roi';
  import { fencePolyState, requestFenceGet } from '../fenceFeed';
  import { rallyState, requestRallyGet } from '../rallyFeed';
  import { getPlanning } from '../planning';
  import { isPx4Now } from '../autopilotStore.svelte';
  import { editionAtLeast } from '../edition';

  import { setWant, dropWant } from '../rawFeed';
  let { config, panelId, updateConfig }: PanelProps = $props();
  /** 标准版及以上才有的任务高级工具（构建期固定；core 下不请求、不渲染、不激活地图拾取） */
  const ADVANCED_MISSION = editionAtLeast('standard');
  // updateConfig 可能是 undefined（单独渲染面板做测试时），所以用可选调用
  const setConfig = (patch: Record<string, unknown>) => updateConfig?.(patch);
  let el: HTMLCanvasElement | undefined = $state();
  /** `.cw` 容器（菜单的定位祖先）—— 菜单坐标要换算到它的坐标系 */
  let cwEl: HTMLDivElement | undefined = $state();
  // 渲染循环持有原始句柄，图层与测距数据也必须写到同一对象。
  let map = $state.raw<MapHandle | null>(null);
  let offlineOpen = $state(false);

  /**
   * 地图上显示哪份数据。
   *
   * - `live`：飞控实时轨迹 + 飞机（打开日志也不抢视野）
   * - `log` ：日志航迹（橙色虚线），视野自动调到这份航迹
   * - `both`：两者都画（默认）
   *
   * 为什么要有这个开关：打开日志后地图会自动跳到日志航迹，用户想切回"飞机现在在哪儿"
   * 时没有出口——只能关掉日志。持久化到布局，刷新后保持。
   */
  /** 日志航迹点数（模板里要显示/控制显隐，必须是 $state 才会跟着变） */
  let trackCount = $state(0);
  const dataSource = $derived(config.logTrack === 'live' || config.logTrack === 'log' ? config.logTrack : 'both');

  function setDataSource(v: 'live' | 'log' | 'both'): void {
    setConfig({ logTrack: v });
    if (map === null) return;
    if (v === 'live') {
      // 切回实时：清掉日志航迹，并把视野还给飞机（有飞机才跟）
      map.setLogTrack(new Float64Array(0), new Float64Array(0), 0);
      map.setLogTrackVisible(false);
      map.setTrackVisible(true);
      map.recenter();
      map.setFollow(true);
      return;
    }
    map.setLogTrackVisible(true);
    // 日志 / 两者：重新推一次航迹。只有"日志"模式才抢视野；"两者"保留用户当前视野
    const t = logState.track;
    map.setLogTrack(t.lat, t.lon, t.count, v === 'log' ? true : 'auto');
    if (v === 'log') map.setFollow(false);
  }

  const planning = getPlanning();
  let surveyOpen = $state(false);
  let surveyEditor = $state.raw<PlanEditor>();
  const editor = $derived(
    surveyOpen
      ? surveyEditor
      : planning.mode && planning.mapId === panelId && !isPx4Now()
        ? planning[planning.mode]
        : undefined
  );
  let edit = $state(false);
  $effect(() => {
    if (map) map.editor = editor ?? null;
    if (editor) {
      edit = false;
      ctxMenu = null;
    }
  });
  let selected = $state(0);
  let waypointList: HTMLDivElement;
  /** ROI 地图工具：激活后在图上单击选点（再次点击更新同一条 ROI），Esc/取消退出。 */
  let roiTool = $state(false);
  /** ROI 高度输入（相对 home，米）。打开工具时用已有 ROI / 当前选中项的高度做默认值。 */
  let roiAlt = $state(String(ROI_DEFAULT_ALT));
  /** ROI 工具的校验/操作反馈（非空时显示在提示条下方） */
  let roiNote = $state('');
  let confirmOpen = $state(false);
  let reviewed = '';
  function uploadSnapshot(): string {
    return JSON.stringify([missionState.lastDownloadAt, missionState.local, missionState.remote]);
  }
  let altDraft = $state('50');
  let latDraft = $state('');
  /** param1..4 的输入缓冲（4 个字符串，随选中项/动作切换刷新） */
  let paramDraft = $state(['', '', '', '']);
  /**
   * 草稿对应的「航点:动作」键。
   *
   * 只在键变化时回填输入框 —— 否则 200 ms 的轮询会在用户把焦点移出输入框
   * （比如去点「应用参数」）的那一瞬间用存储值覆盖草稿，
   * 看起来就是「明明填好了，一点应用还是提示越界」。
   */
  let draftKey = '';
  /** 地图内部状态（跟随/缩放）的只读镜像，供按钮高亮用 */
  let mapDebug = $state({ editEnabled: false, missionCount: 0, hasHome: false, follow: true });

  /**
   * 右键菜单。`null` = 关着。
   *
   * 存了屏幕坐标（x/y）用来定位，也存了地理坐标用来发命令——
   * 两样都要，因为菜单弹出时地图可能还在动（跟随模式）。
   */
  let ctxMenu = $state<{ index: number; lat: number; lon: number; x: number; y: number } | null>(null);

  /**
   * 菜单收边。坐标是**相对 canvas 的布局 CSS px**，收边也用同一把尺子。
   *
   * 尺寸**从 DOM 实测**（`offsetWidth/offsetHeight`，都是布局 px），不用常量：
   * 原来写死 `MENU_W = 240 / MENU_H = 220` 再除以界面缩放，两头都错 ——
   *   - 菜单 CSS 是 `min-width: 178px; max-width: 240px`，宽度随坐标文本变；
   *     高度实测约 150 px，按 220 算会**提前 70 px 就翻到上方**，
   *     于是「点地图下侧，菜单飞到点击点上头」；
   *   - 再除 scale（界面缩放 125% → 240 / 1.25 = 192）把宽度算小，
   *     右侧判断"放得下"，菜单却贴着画布右缘溢出。
   * 下面两个兜底值只在「刚打开、还没量到尺寸」的那一帧用，
   * 取实测尺寸（1280×860 下菜单 178×191，含坐标行/高度行/4 个按钮）。
   */
  const MENU_W_FALLBACK = 178;
  const MENU_H_FALLBACK = 191;

  /** 菜单实测尺寸（布局 px）；0 = 还没量到 */
  let menuBox = $state({ w: 0, h: 0 });
  /** 上次写进去的值（写 state 会触发渲染，值没变就不要重复写） */
  let menuBoxSeen = { w: 0, h: 0 };

  /**
   * 量菜单尺寸。
   *
   * 用 action 而不是 `$effect`：菜单是 `{#if}` 里重建的节点，action 每次挂载都会重跑；
   * 尺寸也不只由 ctxMenu 决定 —— 失败提示文本出现时菜单会变高，ResizeObserver 负责再量一次。
   */
  function measureMenu(node: HTMLDivElement): { destroy(): void } {
    const read = (): void => {
      const w = node.offsetWidth;
      const h = node.offsetHeight;
      if (w > 0 && h > 0 && (w !== menuBoxSeen.w || h !== menuBoxSeen.h)) {
        menuBoxSeen = { w, h };
        menuBox = { w, h };
      }
    };
    read();
    if (typeof ResizeObserver === 'undefined') return { destroy() {} };
    const ro = new ResizeObserver(read);
    ro.observe(node);
    return { destroy: () => ro.disconnect() };
  }

  /**
   * canvas 相对 `.cw` 的偏移。
   *
   * map.ts 给的坐标是**相对 canvas** 的（那里才有 canvas 的 rect），而菜单的
   * positioning 祖先是 `.cw`。两者差多少只能量出来 —— 实测这块布局里 canvas
   * 并不是贴着 `.cw` 的左上角（差 83 px），硬按 0 算就是「点 A、菜单弹在 B」。
   */
  function canvasOffset(): { dx: number; dy: number } {
    if (el === undefined || cwEl === undefined) return { dx: 0, dy: 0 };
    const c = el.getBoundingClientRect();
    const w = cwEl.getBoundingClientRect();
    // rect 是视觉 px，菜单坐标是布局 px —— 差值也要换算（canvas 铺满时就是 0）
    const s = visualScale();
    return { dx: (c.left - w.left) / s, dy: (c.top - w.top) / s };
  }

  /**
   * 布局 px → 视觉 px 的比例（= 界面缩放 × 系统 DPI 缩放）。**只用来换算偏移量**，
   * 不再用它缩放菜单坐标 —— 坐标本身已经是布局 px（见 map.ts 的 `localXY`）。
   *
   * 整条链路：
   *   clientX（视觉） → `localXY` 除以 scale → 布局 px
   *   布局 px 写进 style.left → 浏览器再乘 scale 渲染 → 回到点击处 ✓
   * 所以这里**不能**再除一次 scale，否则就是双重修正，菜单会比指针更靠左上。
   */
  function visualScale(): number {
    const ow = el?.offsetWidth ?? 0;
    if (ow <= 0) return 1;
    const s = (el as HTMLCanvasElement).getBoundingClientRect().width / ow;
    return s > 0.2 && s < 5 ? s : 1;
  }

  /**
   * 菜单定位：**放得下就贴在指针右下，放不下就翻到另一侧**。
   *
   * 早先写的是 `min(坐标, 容器 - 菜单尺寸)` —— 那等于把菜单「压」进边界：
   * 在地图右侧/下侧点任何位置，菜单都停在同一个坐标上（用户的原话是
   * 「固定到某一片区域过不去了」），飞手会以为点没生效。
   *
   * 现在翻边 + 最后夹一次：面板本身比菜单还窄时（窄条布局）只能夹住。
   *
   * 三个坐标量的单位都必须是**布局 px**：点击点（map.ts 的 localXY 已换算）、
   * 菜单实测尺寸（offsetWidth/Height）、容器（clientWidth/Height）。
   * 任何一处混进视觉 px，在 125% 缩放下都会偏 —— 这正是之前"位置不对"的来源。
   */
  function menuPosFor(m: { x: number; y: number }): { left: string; top: string } {
    const { dx, dy } = canvasOffset();
    // 定位祖先是 `.cw`（absolute），边界取它的 padding box —— 与 left/top 同一参照
    const cwW = cwEl?.clientWidth ?? el?.clientWidth ?? 0;
    const cwH = cwEl?.clientHeight ?? el?.clientHeight ?? 0;
    const mw = menuBox.w > 0 ? menuBox.w : MENU_W_FALLBACK;
    const mh = menuBox.h > 0 ? menuBox.h : MENU_H_FALLBACK;
    const gap = 2;

    const x = m.x + dx;
    const y = m.y + dy;

    // 右侧放不下 → 翻到指针左侧（菜单右边贴住指针）
    let left = x + gap;
    if (left + mw + gap > cwW) left = x - mw - gap;
    left = Math.min(left, cwW - mw - gap);
    left = Math.max(gap, left);

    // 下方放不下 → 翻到指针上方（菜单底边贴住指针）
    let top = y + gap;
    if (top + mh + gap > cwH) top = y - mh - gap;
    top = Math.min(top, cwH - mh - gap);
    top = Math.max(gap, top);

    return { left: Math.round(left) + 'px', top: Math.round(top) + 'px' };
  }

  /** 模板直接读它：ctxMenu 换了、或者实测尺寸变了都会重算 */
  const menuPos = $derived.by(() => (ctxMenu === null ? { left: '0px', top: '0px' } : menuPosFor(ctxMenu)));
  /** 飞到此处时用的相对高度，默认取当前高度 */
  let gotoAlt = $state(20);
  let gotoNote = $state('');

  /** 打开菜单时把高度默认成当前相对高度（字段 10，没数据就 20 m） */
  function openCtxMenu(lat: number, lon: number, x: number, y: number, index: number): void {
    ctxMenu = { lat, lon, x, y, index };
    gotoAlt = Math.max(1, Math.round(currentAltRel()));
    gotoNote = '';
  }

  function currentAltRel(): number {
    const v = get();
    return hasSeen(10) ? v[10]! : 20;
  }

  /**
   * 飞到此处。
   *
   * **前置检查在客户端也做一遍**（后端还会校验一次）：
   * 不一致的模式下点了没反应，用户会以为功能坏了。
   */
  function flyToHere(): void {
    const m = ctxMenu;
    if (m === null) return;
    const v = get();
    const armed = hasSeen(36) && v[36]! > 0.5;
    const ap = readAutopilot();
    const mode = hasSeen(37) ? modeName(ap, v[37]!) : '未知';
    // **"该切到哪个模式"按固件说**：PX4 里根本没有叫 GUIDED 的模式，
    // 位置目标走 OFFBOARD（后端 guided_cmd::is_guided 也认 6<<16）。
    // 统一说"切到 GUIDED"会让 PX4 用户在菜单里找不到这个模式。
    const needMode = ap === AUTOPILOT_PX4 ? 'OFFBOARD' : 'GUIDED';
    if (!armed) {
      gotoNote = '未解锁：' + needMode + ' 飞到此处需要先解锁';
      return;
    }
    if (mode !== needMode) {
      gotoNote = '当前模式是 ' + mode + '，请先切到 ' + needMode;
      return;
    }
    const ok = sendRawFrame({
      type: 'guided.goto',
      lat: m.lat,
      lon: m.lon,
      alt: gotoAlt
    });
    // **只显示「已投递」**：飞控不回 ACK 位置目标，说「已发送/已到达」是撒谎。
    // 真正的回执由 guided.ack 帧回来后再更新（guidedFeed 里做）。
    gotoNote = ok
      ? '已投递：' + m.lat.toFixed(6) + ', ' + m.lon.toFixed(6) + ' @ ' + gotoAlt + ' m'
      : '发送失败：链路不可用';
    if (ok) {
      // 先在地图上把标放上去（虚线「待确认」），否则 ack 回来前的几百毫秒里
      // 用户看不到任何反馈，会以为没点上再点一次 —— 那就变成两个目标了。
      setGuidedPending(m.lat, m.lon, gotoAlt);
      ctxMenu = null;
    }
  }

  function refreshDebug(): void {
    const d = map?.debug;
    if (d !== undefined) mapDebug = { ...d, follow: map?.follow ?? true };
  }

  // -------------------------------------------------------------------------
  // param1..4 校验
  // -------------------------------------------------------------------------

  /** 草稿字符串 → 数字。空串按 0（= 清空这一位），非法输入返回 NaN 交给校验去报。 */
  function draftNumber(raw: string): number {
    const s = raw.trim();
    if (s === '') return 0;
    return Number(s);
  }

  /** 悬停提示：这一位是什么、允许范围多少（输入框和标签都用它当 title） */
  function ruleTitle(command: number, i: number): string {
    const label = paramLabels(command)[i] ?? '';
    if (label === '') return '这一位对这个动作不适用';
    const rule = ruleOf(command, i);
    if (rule === null) return label + '（前端没有范围规则，原样发给飞控）';
    const bits: string[] = [];
    if (rule.min !== undefined && rule.max !== undefined) bits.push(rule.min + '..' + rule.max);
    else if (rule.min !== undefined) bits.push('≥ ' + rule.min);
    else if (rule.max !== undefined) bits.push('≤ ' + rule.max);
    if (rule.int === true) bits.push('整数');
    return label + ' · ' + bits.join('，') + ' · ' + rule.hint;
  }

  /** 卡片里 param1..4 的错误（下标 = 位号，'' = 通过）。空标签的位不校验。 */
  function cardParamErrors(): string[] {
    const it = selectedItem;
    if (it === null) return ['', '', '', ''];
    const labels = paramLabels(it.command);
    const out: string[] = [];
    for (let i = 0; i < 4; i++) {
      if (labels[i] === '') {
        out.push('');
        continue;
      }
      out.push(checkParam(it.command, i, draftNumber(paramDraft[i] ?? '')));
    }
    return out;
  }

  /**
   * 把 param1..4 写回。
   *
   * 两道闸：草稿越界就**不写**（写进去的值飞控会照做，事后无从知道是界面放行的）；
   * 空串按 0 处理（清空 = 这一位不用）。
   */
  function applyParams(): void {
    const it = selectedItem;
    if (it === null) return;
    if (cardParamErrors().some((e) => e !== '')) return;
    const nums = [0, 1, 2, 3].map((i) => {
      const n = draftNumber(paramDraft[i] ?? '');
      return Number.isFinite(n) ? n : 0;
    });
    patchWaypoint(it.seq, {
      param1: nums[0]!,
      param2: nums[1]!,
      param3: nums[2]!,
      param4: nums[3]!
    });
    refresh();
  }

  /**
   * 换动作。
   *
   * **必须同步把 param1..4 清零**：不同 command 的位含义完全无关 ——
   * 16 的 p1 是「停留 5 秒」，183 的 p1 是「5 号舵机通道」。
   * 保留旧值等于凭空造出一条「给 5 号通道打 PWM 0」的动作，飞控照收不误。
   * 清零后卡片显示 0 而不是空（草稿由 200ms 轮询从存储回填，显示空串会闪一下又变回 0）；
   * 越界的 0 会被校验拦住并给出原因，用户必须显式填对才能「应用参数」。
   */
  function changeCommand(command: number): void {
    const it = selectedItem;
    if (it === null || it.command === command) return;
    const d = defaultParams(command);
    patchWaypoint(it.seq, { command, param1: d[0]!, param2: d[1]!, param3: d[2]!, param4: d[3]! });
    paramDraft = d.map(String);
    draftKey = it.seq + ':' + command;
    refresh();
  }

  let lonDraft = $state('');

  /** 把输入的纬度/经度写回航点。任一非法就整个放弃，不做部分应用。 */
  function applyCoord(): void {
    if (selectedItem === null) return;
    const lat = Number(latDraft);
    const lon = Number(lonDraft);
    if (!Number.isFinite(lat) || !Number.isFinite(lon)) return;
    if (lat < -90 || lat > 90 || lon < -180 || lon > 180) return;
    moveWaypoint(selectedItem.seq, lat, lon);
    refresh();
  }
  let hover = $state('');
  let rev = $state(0);

  let snap = $state({
    localCount: 0,
    remoteCount: 0,
    touched: false,
    available: false,
    dir: '' as string,
    stage: 'idle' as string,
    received: 0,
    total: 0,
    error: '',
    downloadedOnce: false,
    hasHome: false,
    /** 任务统计快照：missionState.stats 是普通对象，必须搬进响应式快照 statView 才会重算 */
    stats: missionState.stats === null ? null : { ...missionState.stats },
    // **必须在这里放一份**：missionState.local 是普通对象，{#each} 遍历它不会响应变化。
    // 症状是标题计数在变、列表却一直是空的（第一版就是这样）。
    items: [] as { seq: number; command: number; frame: number; alt: number; lat: number; lon: number }[],
    selectedItem: null as null | {
      seq: number;
      command: number;
      frame: number;
      lat: number;
      lon: number;
      alt: number;
      param1: number;
      param2: number;
      param3: number;
      param4: number;
      current: boolean;
      autocontinue: boolean;
    },
    /** 任务模板目录（mission.templates.result，按机型筛选） */
    templates: [] as MissionTemplateInfo[],
    templatesLoading: false,
    templatesError: ''
  });

  /**
   * 当前选中的航点。
   *
   * **不能写成 $derived(missionState.local.find(...))**：missionState 是普通对象，
   * $derived 追踪不到它的变化，改动作/改参数后卡片不会刷新
   * （实测：动作从 16 切到 20，卡片上的输入框仍然可编辑）。
   * 所以由 refresh() 显式同步到 snap 里。
   */
  const selectedItem = $derived(snap.selectedItem);
  let draggingSeq = $state(0);
  let routeOpen = $state(false);
  let firstSeq = $state(1);
  let lastSeq = $state(1);
  let copiedPoint = $state.raw<MissionItem>();
  let speedMode = $state(false);
  let speedType = $state(1);
  let batchSpeed = $state<number>();
  const speedRows = $derived.by(() => {
    void rev;
    return speedMode && batchSpeed !== undefined ? speedTargets(firstSeq, lastSeq, speedType, batchSpeed) : [];
  });

  function applyBatchSpeed(): void {
    if (!edit || !snap.available || batchSpeed === undefined || !speedRows.length) return;
    const updated = setRouteSpeed(firstSeq, lastSeq, speedType, batchSpeed);
    if (!updated) return;
    batchNote = '已修改 ' + updated + ' 条本地变速指令';
    batchSpeed = undefined;
    draftKey = '';
    refresh();
  }

  let batchMeters = $state<number | undefined>();
  let picked = $state<number[]>([]);
  let boxing = $state(false);
  let box = $state<{ x: number; y: number; endX: number; endY: number } | null>(null);
  let revision = -1;
  let canUndo = $state(false);
  let canRedo = $state(false);
  let loading = $state(0);
  let tileErrors = $state(0);
  let crossings = $state<number[]>([]);
  let checkedGeometry = $state('');

  function updateRouteTools(): void {
    loading = map?.tileView?.pending ?? 0;
    tileErrors = map?.tileView?.failed ?? 0;
    canUndo = routeHistory.past.length > 0;
    canRedo = routeHistory.future.length > 0;
    if (revision !== routeHistory.revision || !edit || editor) {
      revision = routeHistory.revision;
      if (picked.length) picked = [];
      boxing = false;
      box = null;
    }
    const polygon = planning.fence?.points ?? fencePolyState.vertices;
    if (!routeOpen || isPx4Now() || polygon.length < 3) {
      if (checkedGeometry) {
        crossings = [];
        checkedGeometry = '';
      }
      return;
    }
    const route = missionState.local.filter((r) => coordsUsed(r.command).lat && coordRole(r.command) !== 'roi');
    const key = JSON.stringify([route, polygon]);
    if (key !== checkedGeometry) {
      checkedGeometry = key;
      crossings = fenceCrossings(route, polygon);
    }
  }

  function endBox(): void {
    if (box && el) {
      const { dx, dy } = canvasOffset();
      picked =
        map?.inBox?.(box.x - dx, box.y - dy, box.endX - dx, box.endY - dy).filter((n) => {
          const item = snap.items[n - 1];
          return item && isRelativeWaypoint(item);
        }) ?? [];
      batchMeters = undefined;
      batchNote = picked.length ? '' : '框内无可改高航点，已返回序号范围';
    }
    boxing = false;
    box = null;
  }

  function historyStep(redo: boolean): void {
    stepRoute(redo);
    batchNote = draftKey = '';
    map?.setSelected(0);
    refresh();
  }

  let batchNote = $state('');
  const profile = $derived.by(() => {
    const points = snap.items.filter(isRelativeWaypoint);
    if (!points.length) return null;
    const heights = points.map((p) => p.alt);
    const low = Math.min(...heights);
    const high = Math.max(...heights);
    return {
      low,
      high,
      line: points
        .map((p, i) =>
          [
            4 + (192 * i) / Math.max(1, points.length - 1),
            high === low ? 28 : 50 - (44 * (p.alt - low)) / (high - low)
          ].join(',')
        )
        .join(' ')
    };
  });

  function reorder(from: number, to: number): void {
    if (!edit || !snap.available || !reorderWaypoint(from, to)) return;
    draftKey = '';
    map?.setSelected(missionState.selected);
    refresh();
  }

  function applyBatchAltitude(): void {
    if (!edit || !snap.available || batchMeters === undefined || revision !== routeHistory.revision) return;
    const count = picked.length
      ? setRouteAltitude(1, snap.localCount, batchMeters, new Set(picked))
      : setRouteAltitude(firstSeq, lastSeq, batchMeters);
    if (count) batchMeters = undefined;
    batchNote = count ? '已修改 ' + count + ' 个本地航点' : '范围无效或没有需要修改的相对高度航点';
    draftKey = '';
    refresh();
  }
  /** 真正可用的 ROI 选点状态：任务通道可用、处于编辑态且工具已打开 */
  const roiActive = $derived(ADVANCED_MISSION && roiTool && edit && snap.available);
  // 起降动作保留固件使用的原始坐标，可手动核对；不据此假定实际飞行轨迹。
  const coordUse = $derived(
    selectedItem?.command === 21 || selectedItem?.command === 22
      ? { lat: true, lon: true, alt: true }
      : coordsUsed(selectedItem?.command ?? 16)
  );

  /** 这一条「执行在哪儿」。DO_ 系挂在上一个航点上，说清楚比笼统的「无坐标」有用。 */
  const execAt = $derived.by(() => {
    const it = selectedItem;
    if (it === null || coordRole(it.command) !== 'after') return '';
    const prev = snap.items.filter((x) => x.seq < it.seq && coordRole(x.command) === 'nav').pop();
    return prev ? '前一导航点 #' + prev.seq : '';
  });

  /**
   * 给列表里「无坐标」的行一个说明。
   *
   * 光显示 `—` 用户会以为是数据没到；而笼统一句「不使用经纬度」也不准确 ——
   * DO_ 系是**到上一个航点才触发**，和 JUMP/返航/降落完全是两回事。
   */
  /** 列表里那三格的短标签：比「无坐标」具体，又不至于占太宽 */
  function coordTag(command: number): string {
    switch (coordRole(command)) {
      case 'after':
        return '任务动作';
      case 'flow':
        return '流程';
      case 'home':
        return '返航点';
      case 'here':
        return '降落';
      case 'takeoff':
        return '起飞';
      case 'roi':
        return 'ROI 目标';
      default:
        return '无坐标';
    }
  }

  function coordTooltip(command: number): string {
    const name = CMD_NAMES[command] ?? String(command);
    switch (coordRole(command)) {
      case 'after':
        return name + '：任务动作，不单独绘制航点';
      case 'flow':
        return name + '：纯流程控制（跳转），不涉及位置';
      case 'home':
        return name + '：用 home 点返航，本行不读坐标';
      case 'here':
        return name + '：降落坐标与高度见任务详情';
      case 'takeoff':
        return name + '：起飞坐标与高度见任务详情';
      case 'roi':
        return name + '：任务兴趣点，飞控执行到此项时把相机/机头指向该坐标，不要求飞到该点';
      default:
        return '';
    }
  }

  /**
   * 卡片顶部那条「哪些字段被灰掉、为什么」的说明。
   *
   * 光把输入框灰掉不够：用户会以为是控件坏了、或者数据没下来，
   * 然后去别处找原因（改完坐标发现飞机没去，会怀疑地面站没写进去）。
   * 按 coordRole 分开说 —— 尤其 DO_ 系要说「到上一个航点才执行」，
   * 一句「不参与导航」太宽泛。
   */
  function coordHint(command: number): string {
    const name = CMD_NAMES[command] ?? String(command);
    switch (coordRole(command)) {
      case 'after':
        return (
          name + ' 不单独使用航点坐标，执行时机由固件和任务顺序决定。' + (execAt === '' ? '' : '（' + execAt + '）')
        );
      case 'flow':
        return name + ' 只是流程控制（跳转），不涉及位置，请核对目标序号。';
      case 'home':
        return name + ' 用 home 点返航，不读本行的经纬度和高度。';
      case 'here':
        return name + ' · 请核对降落位置与高度，零坐标的含义取决于固件。';
      case 'takeoff':
        return name + ' 起飞坐标与高度见任务详情；经纬度这一条填了也不生效。';
      case 'roi':
        return (
          name +
          ' 是任务兴趣点（ROI）：执行到这一项时相机/机头指向该坐标，飞机不会飞到该点，它也不参与航线连线。' +
          ' 可点工具栏「◎ ROI」在地图上重新选点（更新这一项，不叠加）。'
        );
      default:
        return '';
    }
  }

  /**
   * 动作下拉的分组数据。
   *
   * ACTION_GROUPS 是手写的四组；**飞控下载回来的任务可能带本表没列的命令**
   * （换固件、别人用 QGC 编的任务），只按组渲染会让 select 找不到匹配项、显示空白。
   * 所以末尾补一个「其它」组兜住：表里有但没分组的，加上当前选中的未知命令。
   */
  const actionGroups = $derived.by(() => {
    const grouped: { label: string; commands: number[] }[] = [];
    // 用数组而不是 Set：这个派生在响应式上下文里跑，
    // eslint 的 svelte/prefer-svelte-reactivity 会把裸 Set 当成可变响应式状态报错；
    // 这里只有十几个命令，includes 的开销可以忽略。
    const known: number[] = [];
    for (const g of ACTION_GROUPS) {
      const cmds = g.commands.filter((c) => CMD_NAMES[c] !== undefined);
      if (cmds.length === 0) continue;
      for (const c of cmds) if (!known.includes(c)) known.push(c);
      grouped.push({ label: g.label, commands: cmds });
    }
    const rest = Object.keys(CMD_NAMES)
      .map(Number)
      .filter((c) => !known.includes(c));
    const cur = selectedItem?.command ?? 0;
    if (cur !== 0 && !known.includes(cur) && !rest.includes(cur)) rest.push(cur);
    if (rest.length > 0) grouped.push({ label: '其它', commands: rest });
    return grouped;
  });

  /**
   * 这个动作有没有任何一位参数。
   *
   * 20 返航的 param1..4 全都不适用，
   * 四行灰掉的输入框只会让卡片变长、让人以为漏了东西；
   * 这种情况干脆整块不渲染，换一句「这个动作没有参数」。
   */
  const hasParams = $derived(paramLabels(selectedItem?.command ?? 16).some((l) => l !== ''));

  /** 卡片里 param1..4 的校验结果（随草稿变化） */
  const paramErrors = $derived(cardParamErrors());
  const paramOk = $derived(paramErrors.every((e) => e === ''));
  /** 第一条错误，用来当按钮 title 和说明文字 */
  const paramReason = $derived(paramErrors.find((e) => e !== '') ?? '');

  function pushMission(): void {
    if (map === null) return;
    const n = missionState.local.length;
    const lat = new Float64Array(n);
    const lon = new Float64Array(n);
    const alt = new Float32Array(n);
    /**
     * 哪些点真的要用坐标。
     *
     * DO_ 系动作（改变速/延时/设舵机…）的 lat/lon 是 0，
     * 不告诉地图的话它会画在 (0,0)，连线甩到非洲西海岸。
     */
    const hasCoord = new Uint8Array(n);
    for (let i = 0; i < n; i++) {
      const it = missionState.local[i]!;
      const use = coordsUsed(it.command);
      lat[i] = it.lat;
      lon[i] = it.lon;
      alt[i] = it.alt;
      // ROI 使用 lat/lon/alt，但它是兴趣点目标而不是导航航点：不参与连线/编号/命中。
      hasCoord[i] = use.lat && coordRole(it.command) !== 'roi' ? 1 : 0;
    }
    const home = missionState.remoteHome;
    map.setMission(lat, lon, alt, n, home?.lat ?? Number.NaN, home?.lon ?? Number.NaN, home !== null, hasCoord);
    // ROI 单独画成洋红靶环；没有任何 ROI 时清除旧标记。core 不显示 ROI 标记。
    const roi = ADVANCED_MISSION ? findRoiItem(missionState.local) : undefined;
    map.setRoiMarker(roi?.lat ?? 0, roi?.lon ?? 0, roi?.alt ?? 0, roi !== undefined);
  }

  /** 列表里点一行：选中它，并让地图居中到该航点（MP 的交互习惯）。 */
  function selectWp(seq: number): void {
    missionState.selected = seq;
    selected = seq;
    map?.setSelected(seq);
    const point = snap.items.find((it) => it.seq === seq);
    if (point && coordsUsed(point.command).lat) map?.centerOn(point.lat, point.lon);
    refreshDebug();
    refresh();
  }

  let layersOpen = $state(false);
  const layerStatus = $derived.by(() => {
    void rev;
    return {
      fence: {
        stage: fencePolyState.stage,
        dirty: planning.fence?.dirty,
        busy: fencePolyState.stage === 'running',
        available: fencePolyState.available,
        count: planning.fence?.points.length ?? fencePolyState.vertices.length,
        error: fencePolyState.error
      },
      rally: {
        stage: rallyState.stage,
        dirty: planning.rally?.dirty,
        busy: rallyState.stage === 'running',
        available: rallyState.available,
        count: planning.rally?.points.length ?? rallyState.points.length,
        error: rallyState.error
      }
    };
  });
  const showFence = $derived(config.showFence !== false || editor?.kind === 'fence');
  const showRally = $derived(config.showRally !== false || editor?.kind === 'rally');
  // 空中交通图层默认关闭：raw 未订阅不推，不能让所有用户为看不见的标记付带宽。
  const showTraffic = $derived(config.showTraffic === true);
  let ruler = $state<{ lat: number; lon: number }[]>([]);
  const measured = $derived.by(() => {
    const [a, b] = ruler;
    if (!a || !b) return '';
    const rad = Math.PI / 180;
    const h =
      Math.sin(((b.lat - a.lat) * rad) / 2) ** 2 +
      Math.cos(a.lat * rad) * Math.cos(b.lat * rad) * Math.sin(((b.lon - a.lon) * rad) / 2) ** 2;
    const meters = 12742000 * Math.asin(Math.sqrt(Math.min(1, h)));
    return meters < 1000 ? meters.toFixed(1) + ' m' : (meters / 1000).toFixed(2) + ' km';
  });

  $effect(() => {
    if (map) map.ruler = ruler;
  });

  // 空中交通图层：显式开启时才订阅 raw 并把目标投到地图；关闭时清除标记并退订。
  $effect(() => {
    if (showTraffic) startTraffic();
    return () => {
      if (showTraffic) stopTraffic();
    };
  });
  $effect(() => {
    // rev 是本面板的刷新节拍（200 ms），用它驱动交通标记同步，避免自建定时器。
    void rev;
    if (!map) return;
    if (!showTraffic) {
      map.setTrafficMarks([], false);
      return;
    }
    const marks = trafficTargets().map((t) => ({
      lat: t.lat,
      lon: t.lon,
      label: t.label || (t.source === 'adsb' ? 'ADS-B' : 'R-ID'),
      height: t.height ?? t.altMsl
    }));
    map.setTrafficMarks(marks, true);
  });

  $effect(() => {
    // 独立地图没有编辑面板，复用已有的飞控快照刷新节拍。
    void rev;
    if (!map) return;
    syncCircle();
    const layers: NonNullable<MapHandle['layers']> = {};
    if (!isPx4Now() && showFence && editor?.kind !== 'fence') {
      layers.fence = planning.fence ?? { kind: 'fence', points: fencePolyState.vertices, dirty: false };
    }
    if (!isPx4Now() && showRally && editor?.kind !== 'rally') {
      layers.rally = planning.rally ?? {
        kind: 'rally',
        points: rallyState.points.map(({ lat, lng }) => ({ lat, lon: lng })),
        dirty: false
      };
    }
    map.layers = layers;
  });

  function addPlanPoint(kind: 'fence' | 'rally'): void {
    const target = planning[kind];
    if (!ctxMenu || !target || target.busy) return;
    target.add(ctxMenu.lat, ctxMenu.lon);
    if (kind === 'fence' && !showFence) setConfig({ showFence: true });
    if (kind === 'rally' && !showRally) setConfig({ showRally: true });
    ctxMenu = null;
  }

  async function copyPosition(): Promise<void> {
    const point = ctxMenu;
    if (!point) return;
    try {
      await navigator.clipboard.writeText(point.lat.toFixed(7) + ', ' + point.lon.toFixed(7));
      if (ctxMenu === point) ctxMenu = null;
    } catch {
      gotoNote = '剪贴板不可用，请选中上方坐标复制';
    }
  }

  function syncCircle(): void {
    const enabled = (getParamValue('FENCE_ENABLE') ?? 0) > 0.5;
    const types = getParamValue('FENCE_TYPE') ?? 0;
    map?.setFence(showFence && enabled && (types & 2) !== 0, getParamValue('FENCE_RADIUS') ?? 0);
  }

  function refresh(): void {
    selected = missionState.selected;
    updateRouteTools();
    snap = {
      localCount: missionState.local.length,
      remoteCount: missionState.remote.length,
      touched: missionState.touched,
      available: missionState.available,
      dir: missionState.dir,
      stage: missionState.stage,
      received: missionState.received,
      total: missionState.total,
      error: missionState.error,
      downloadedOnce: missionState.downloadedOnce,
      hasHome: missionState.remoteHome !== null,
      stats: missionState.stats === null ? null : { ...missionState.stats },
      items: missionState.local.map((x) => ({
        seq: x.seq,
        command: x.command,
        frame: x.frame,
        alt: x.alt,
        lat: x.lat,
        lon: x.lon
      })),
      // 深拷贝一份：直接引用原对象的话，改属性不会触发 Svelte 更新
      selectedItem: (() => {
        const hit = missionState.local.find((x) => x.seq === selected);
        return hit === undefined ? null : { ...hit };
      })(),
      // 只展示当前所选机型的模板目录：切了机型而新响应还没到时先显示加载中，不显示旧机型模板
      templates: missionState.templates.vehicle === tplVehicle ? missionState.templates.list : [],
      templatesLoading: missionState.templates.loading,
      templatesError: missionState.templates.error
    };
    const it = selectedItem;
    // 只在「选了别的航点 / 动作变了」时回填草稿（见 draftKey 的注释）
    const key = it === null ? '' : it.seq + ':' + it.command;
    if (it !== null && key !== draftKey) {
      draftKey = key;
      altDraft = String(it.alt);
      latDraft = it.lat.toFixed(7);
      lonDraft = it.lon.toFixed(7);
      paramDraft = [String(it.param1), String(it.param2), String(it.param3), String(it.param4)];
    }
    pushMission();
    refreshDebug();
    // 围栏：参数一变就更新地图上的圈（FENCE_ENABLE=0 时自动清除）
    syncCircle();
    rev++;
  }

  onMount(() => {
    // **必须先 acquireParams**：paramsFeed 只在有人订阅时才拉数据，
    // 否则 getParamValue 恒为 null —— 围栏参数明明写进去了，地图却读不到。
    // 这里是引用计数，多个面板同时订阅不会重复拉取。
    const releaseParams = acquireParams();
    // 围栏参数可能被另一个面板（地理围栏面板）改动，本面板不会收到任何回调。
    // 所以单独轮询：1.5 秒一次，只读两个参数，代价可忽略。
    const fenceTimer = window.setInterval(() => {
      syncCircle();

      // RTK 标记的**第二道推送**：不走响应式，直接读状态对象。
      //
      // 上面有一个 $effect 做同样的事，按理会即时生效；但「数据到了、地图上就是没有」
      // 这种问题排查成本太高（Svelte 的 effect 依赖收集在跨模块 $state 上比较微妙），
      // 直接挂进已有的 1.5 秒轮询里，最坏也就延迟 1.5 秒，但一定不会漏。
      const rtcm = rtk.rtcm;
      map?.setRtkMarks(
        rtcm?.base_lat != null && rtcm?.base_lon != null ? { lat: rtcm.base_lat, lon: rtcm.base_lon } : null,
        rtk.gga_lat != null && rtk.gga_lon != null
          ? { lat: rtk.gga_lat, lon: rtk.gga_lon, source: rtk.gga_source }
          : null
      );
    }, 1500);
    if (el === undefined) {
      window.clearInterval(fenceTimer);
      return;
    }
    const params = new URLSearchParams(location.search);
    const wanted = typeof config.provider === 'string' ? config.provider : null;
    const requested = providerById(params.get('provider'));
    const resolved = resolveProvider(requested?.id ?? wanted);
    if (requested && requested.id !== wanted) setConfig({ provider: requested.id });
    const zParam = params.get('z');
    const z = zParam !== null && zParam !== '' ? Number(zParam) : Number.NaN;
    // 优先级：URL 上的 ?z= （验收/分享用）> 上次浏览点 > 默认
    const saved = loadView();
    const m = createMap(el, {
      provider: resolved.provider,
      initialZoom: Number.isFinite(z) ? z : (saved?.z ?? 16),
      initialCenter: saved !== null ? { lat: saved.lat, lon: saved.lon } : undefined,
      onViewChange: (lat: number, lon: number, z: number) => {
        saveView(lat, lon, z);
        // 同步给共享 store：RTK 面板可以把「地图中心」当 GGA 上报位置
        noteMapCenter(lat, lon, z);
      }
    });
    map = m;
    m.start();
    // **只在有真实视野时才同步中心**：没保存过视野时地图会落在默认的北京，
    // 而「地图中心」是 GGA 的来源之一——把北京当成上报位置比不报更糟。
    // 中心为空时 mapView.ready 保持 false，RTK 面板就不会推这个值。
    if (saved !== null) noteMapCenter(saved.lat, saved.lon, m.zoom);

    m.canSplitLeg = canSplitLeg;
    m.onSplitLeg = (seq, lat, lon) => {
      if (!edit || editor || !insertMidpoint(seq, lat, lon)) return;
      draftKey = '';
      m.setSelected(missionState.selected);
      refresh();
    };
    m.onAddWaypoint = (lat: number, lon: number) => {
      addWaypoint(lat, lon, missionState.selected);
      refresh();
    };
    m.onMoveWaypoint = (seq, lat, lon, start) => {
      moveWaypoint(seq, lat, lon, start);
      hover = lat.toFixed(6) + ', ' + lon.toFixed(6);
      pushMission();
    };
    m.onSelectWaypoint = (seq: number) => {
      missionState.selected = seq;
      selected = seq;
      // 必须 refresh：snap.selectedItem 是 refresh() 里同步的，
      // 少了这一步点地图上的航点不会弹出卡片。
      refresh();
      waypointList?.children[seq - 1]?.scrollIntoView({ block: 'nearest' });
    };
    m.onDeleteWaypoint = (seq: number) => {
      if (removeWaypoint(seq)) {
        draftKey = '';
        m.setSelected(missionState.selected);
      }
      refresh();
    };
    m.onContextMenu = openCtxMenu;
    if (ADVANCED_MISSION) {
      m.onRoiPick = (lat: number, lon: number) => {
        placeRoiAt(lat, lon);
      };
    }
    m.setEditEnabled(false);

    // GUIDED 目标点：状态变化时同步给地图（目标可能由别处设置，比如状态栏按钮）。
    // **优先画 ack 过的目标**；还没 ack 就画本地刚投递的「待确认」标。
    const syncGuided = (): void => {
      const confirmed = guidedState.target;
      const t = confirmed ?? guidedState.pending;
      m.setGuidedTarget(t?.lat ?? 0, t?.lon ?? 0, t?.alt ?? 0, t !== null, confirmed === null);
    };
    syncGuided();
    const offGuided = onGuided(syncGuided);

    const positionFeed = 'map-position-' + panelId;
    setWant(positionFeed, ['GLOBAL_POSITION_INT'], 10);
    const unregister = registerPanelFps(panelId, () => map?.fps ?? 0);

    const wpParam = params.get('waypoints');
    const count = wpParam !== null ? Math.max(0, Math.floor(Number(wpParam))) : 0;
    if (count > 0) m.setWaypoints(syntheticWaypoints(count), count);

    const poll = window.setInterval(refresh, 200);
    refresh();

    // 异步计算结果（stats / transform）从 App 的 onControl 进来，不走本组件的事件，
    // 订阅后立刻刷新快照 —— 否则要等 200ms 轮询，变换看起来"卡了一下"。
    const offMissionResult = onMissionResult(refresh);

    /**
     * 统计只在**本地航点真的变了**时重算：600 ms 检查一次签名（条数 + 每条的坐标/高度）。
     * 不能挂进 200 ms 的 refresh —— 那会每 200 ms 发一帧 WS，把链路刷爆。
     * 用签名而不是 rev：拖动地图点也会改坐标，签名能捕捉到。
     */
    // core 下任务统计是标准版能力：不启动轮询、不请求后端。
    const statsTimer = ADVANCED_MISSION
      ? window.setInterval(() => {
          if (!snap.available || missionState.local.length === 0) {
            lastStatsSig = '';
            return;
          }
          const sig = statsSignature();
          if (sig === lastStatsSig) return;
          lastStatsSig = sig;
          requestStats();
        }, 600)
      : 0;

    /**
     * 日志航迹：打开日志后自动画到地图上（橙色虚线 + 起终点）。
     *
     * 只在**数组引用变化**时推给画布：logState.track 每份日志才换一次，
     * 每 200 ms 重推一次会让地图每次都重算投影（2000 个点）。
     */
    /**
     * 曲线游标 → 地图上的位置。
     *
     * 用二分在航迹的时间轴（升序）里找最近点：游标是连续时间，航迹是离散采样，
     * 取最近点比插值更诚实（"那一刻最近的定位点"）。
     */
    let lastCursor: number | null | undefined = undefined;
    let lastCursorTrack: Float64Array | undefined;
    let lastCursorSource: typeof dataSource | undefined;
    let lastEventFocus: typeof logState.eventFocus;
    let observedEventFocus: typeof logState.eventFocus;
    const cursorTimer = window.setInterval(() => {
      const focus = logState.eventFocus;
      const t = focus?.timeUs ?? logState.cursorUs;
      const tr = logState.track;
      if (focus !== observedEventFocus) {
        observedEventFocus = focus;
        if (focus && dataSource === 'live') setDataSource('log');
      }
      if (t === lastCursor && tr.t === lastCursorTrack && dataSource === lastCursorSource && focus === lastEventFocus)
        return;
      lastCursor = t;
      lastCursorTrack = tr.t;
      lastCursorSource = dataSource;
      if (t === null || dataSource === 'live') {
        m.setLogCursor(null, null);
        return;
      }
      if (tr.count === 0) {
        m.setLogCursor(null, null);
        return;
      }
      let lo = 0;
      let hi = tr.count - 1;
      while (lo < hi) {
        const mid = (lo + hi) >> 1;
        if (tr.t[mid]! < t) lo = mid + 1;
        else hi = mid;
      }
      // 与左邻比较，取更近的那个
      let idx = lo;
      if (idx > 0 && Math.abs(tr.t[idx - 1]! - t) <= Math.abs(tr.t[idx]! - t)) idx -= 1;
      if (focus && (tr.t[idx]! < focus.t0 || tr.t[idx]! > focus.t1)) {
        m.setLogCursor(null, null);
        return;
      }
      m.setLogCursor(tr.lat[idx]!, tr.lon[idx]!);
      if (focus && focus !== lastEventFocus) {
        lastEventFocus = focus;
        m.centerOn(tr.lat[idx]!, tr.lon[idx]!, Math.max(15, m.zoom));
      } else if (!focus) {
        lastEventFocus = null;
      }
    }, 120);

    let lastTrackLat: Float64Array | null = null;
    const trackTimer = window.setInterval(() => {
      const t = logState.track;
      trackCount = t.count;
      if (t.lat === lastTrackLat) return;
      lastTrackLat = t.lat;
      // 数据源是"实时"时就不把日志航迹推给画布：用户明确表示现在只看飞机
      if (dataSource === 'live') return;
      m.setLogTrackVisible(true);
      // 只有"日志"模式才抢视野；"两者"保留用户当前看的范围
      // 日志模式：总是对齐到航迹；两者模式：只在"现在根本看不到这条航迹"时才挪视野
      m.setLogTrack(t.lat, t.lon, t.count, logState.eventFocus ? false : dataSource === 'log' ? true : 'auto');
      refresh();
    }, 300);

    return () => {
      window.clearInterval(poll);
      window.clearInterval(trackTimer);
      window.clearInterval(cursorTimer);
      window.clearInterval(fenceTimer);
      window.clearInterval(statsTimer);
      offMissionResult();
      releaseParams();
      dropWant(positionFeed);
      unregister();
      offGuided();
      m.stop();
      map = null;
    };
  });

  $effect(() => {
    map?.setEditEnabled(edit && snap.available);
  });

  // ROI 工具只在可编辑时选点；退出编辑/任务通道不可用时自动解除，避免留下隐形激活态。
  $effect(() => {
    const active = roiActive;
    map?.setRoiPickEnabled(active);
    if (!active && roiTool) cancelRoiTool();
  });

  /**
   * RTK 标记：基准站（来自 RTCM 1005）与当前上报的 GGA 位置。
   *
   * **必须放在组件顶层**。放在 onMount 回调里是不生效的 —— Svelte 5 的 $effect
   * 只能在组件初始化期间同步注册，异步回调里调用不会报错，但也不会运行。
   * 这就是「数据都对、地图上就是不显示」的原因。
   */
  // 「在地图上定位」：RTK 面板请求后，把地图移过去（一次性，用 seq 去重）
  let lastFocusSeq = 0;
  $effect(() => {
    const seq = mapView.focusSeq;
    if (seq === lastFocusSeq || map === null) return;
    const lat = mapView.focusLat;
    const lon = mapView.focusLon;
    if (lat === null || lon === null) return;
    lastFocusSeq = seq;
    map.centerOn(lat, lon, mapView.focusZoom);
  });

  /** 首次收到 RTK 基准站坐标时自动定位一次（只一次，之后不打扰用户浏览） */
  let rtkAutoFocused = false;

  $effect(() => {
    const handle = map;
    if (handle === null) return;
    const rtcm = rtk.rtcm;
    const base =
      rtcm != null && rtcm.base_lat !== null && rtcm.base_lon !== null
        ? { lat: rtcm.base_lat, lon: rtcm.base_lon }
        : null;
    const gga =
      rtk.gga_lat !== null && rtk.gga_lon !== null
        ? { lat: rtk.gga_lat, lon: rtk.gga_lon, source: rtk.gga_source }
        : null;
    handle.setRtkMarks(base, gga);

    // 第一次拿到坐标就把地图移过去：否则标记很可能在视野外，「没看到」就变成了
    // 一个查不出原因的问题（数据全对，就是看不见）。只在首次做，之后不再打断。
    if (!rtkAutoFocused && base !== null) {
      rtkAutoFocused = true;
      handle.centerOn(base.lat, base.lon, 15);
    }
  });

  $effect(() => {
    const wanted = typeof config.provider === 'string' ? config.provider : '';
    const next = providerById(wanted);
    if (next === undefined) return;
    if (map !== null && map.provider.id !== next.id) map.setProvider(next);
  });

  function syntheticWaypoints(n: number): Float32Array {
    const pts = new Float32Array(n * 2);
    let seed = 0x2545f491;
    const rnd = () => {
      seed = (seed * 1664525 + 1013904223) >>> 0;
      return seed / 4294967296;
    };
    for (let i = 0; i < n; i++) {
      pts[i * 2] = 39.9087 + (rnd() - 0.5) * 0.012;
      pts[i * 2 + 1] = 116.3975 + (rnd() - 0.5) * 0.012;
    }
    return pts;
  }

  function onUploadClick(): void {
    const gate = canUpload();
    if (!gate.ok) {
      missionState.error = gate.reason;
      refresh();
      return;
    }
    // 参数越界一律挡住上传：这一段在飞控眼里就是命令，发出去之后没人再拦
    if (badParams.length > 0) {
      missionState.error = '有 ' + badParams.length + ' 处参数越界，先改好再上传：' + String(badParams[0]);
      refresh();
      return;
    }
    reviewed = uploadSnapshot();
    confirmOpen = true;
  }

  function doUpload(): void {
    confirmOpen = false;
    if (reviewed !== uploadSnapshot() || badParams.length || !missionState.available) {
      missionState.error = '任务或连接已变化，请重新核对后上传';
    } else {
      submitUpload();
    }
    refresh();
  }

  function applyAlt(): void {
    const it = selectedItem;
    if (it === null) return;
    const v = Number(altDraft);
    if (!Number.isFinite(v) || v < -100 || v > 10000) return;
    patchWaypoint(it.seq, { alt: v });
    refresh();
  }

  // ---------------------------------------------------------------------------
  // ROI 地图工具（GAP 3.10）：DO_SET_ROI = 201，固定坐标模式 param1=3
  // ---------------------------------------------------------------------------

  /** 打开工具时的默认高度：已有 ROI（再次进入就是更新它）> 当前选中项 > 默认值。 */
  function roiStartAlt(): number {
    const existing = findRoiItem(missionState.local);
    if (existing !== undefined && Number.isFinite(existing.alt)) return existing.alt;
    const it = snap.selectedItem;
    if (it !== null && Number.isFinite(it.alt)) return it.alt;
    return ROI_DEFAULT_ALT;
  }

  function cancelRoiTool(): void {
    roiTool = false;
    roiNote = '';
  }

  function toggleRoiTool(): void {
    if (!ADVANCED_MISSION || !snap.available || !edit) return;
    if (roiTool) {
      cancelRoiTool();
      return;
    }
    roiAlt = String(roiStartAlt());
    roiNote = '';
    ctxMenu = null;
    // 同一排的其它弹层先收起，避免挡住地图上的 ROI 提示。
    xformOpen = false;
    fileOpen = false;
    tplOpen = false;
    roiTool = true;
  }

  /** 地图单击选点：生成/更新唯一一条 ROI（纯逻辑在 studio/roi.ts），只改本地草稿。 */
  function placeRoiAt(lat: number, lon: number): void {
    if (!ADVANCED_MISSION || !roiActive) return;
    const raw = String(roiAlt).trim();
    const alt = raw === '' ? Number.NaN : Number(raw);
    if (!Number.isFinite(alt)) {
      roiNote = 'ROI 高度必须是有效数字（不能为空）';
      return;
    }
    if (alt < -100 || alt > 10000) {
      roiNote = 'ROI 高度需在 -100..10000 m 之间';
      return;
    }
    const result = upsertRoi(missionState.local, { lat, lon, alt });
    if (!result.ok) {
      roiNote = result.error;
      return;
    }
    rememberRoute();
    missionState.local = result.items;
    missionState.touched = true;
    // 选中 ROI，让左侧列表与卡片回显它（坐标、高度、动作名）。
    missionState.selected = result.seq;
    refresh();
    roiNote =
      (result.replaced ? '已更新 ROI #' : '已新增 ROI #') +
      result.seq +
      ' · ' +
      lat.toFixed(6) +
      ', ' +
      lon.toFixed(6) +
      ' @ ' +
      String(alt) +
      ' m · 继续点击地图可重新选点（替换同一条 ROI），Esc 或「取消」退出';
  }

  /** Esc 退出 ROI 工具（不干扰其它输入框里的 Esc）。 */
  function onWindowKeydown(e: KeyboardEvent): void {
    if (e.key === 'Escape' && (ctxMenu || layersOpen)) {
      ctxMenu = null;
      layersOpen = false;
      return;
    }
    if (e.key === 'Escape' && roiTool) {
      e.preventDefault();
      cancelRoiTool();
    }
  }

  // ---------------------------------------------------------------------------
  // 任务变换 + 统计（计算在 Rust 的 mission crate，前端只发参数、画结果）
  // ---------------------------------------------------------------------------

  let xformOpen = $state(false);
  let xfNorth = $state('10');
  let xfEast = $state('0');
  let xfDeg = $state('90');
  let xfFactor = $state('1.5');
  let xfAlt = $state('50');
  let xfAltMode = $state<'set' | 'offset'>('set');
  let xfNote = $state('');

  // ---------------------------------------------------------------------------
  // 任务文件 / KML（解析与生成在 Rust 的 mission::io，前端只做文件读写）
  // ---------------------------------------------------------------------------

  let fileOpen = $state(false);
  let ioBusy = $state(false);
  let ioNote = $state('');
  let fileEl: HTMLInputElement | undefined = $state();
  /** 点击「打开」时记住这次要按哪种格式解析（input 的 change 事件不携带它） */
  let importFormat: MissionIoFormat = 'json';

  function ioFileName(format: MissionIoFormat): string {
    const d = new Date();
    const p = (n: number) => String(n).padStart(2, '0');
    const stamp =
      d.getFullYear().toString() + p(d.getMonth() + 1) + p(d.getDate()) + '-' + p(d.getHours()) + p(d.getMinutes());
    const ext: Record<MissionIoFormat, string> = {
      json: '.json',
      kml: '.kml',
      qgc_plan: '.plan',
      mp_waypoints: '.waypoints'
    };
    const prefix = format === 'qgc_plan' ? 'rgcs-qgc-' : format === 'mp_waypoints' ? 'rgcs-mp-' : 'rgcs-mission-';
    return prefix + stamp + ext[format];
  }

  function ioMime(format: MissionIoFormat): string {
    if (format === 'kml') return 'application/vnd.google-earth.kml+xml';
    if (format === 'mp_waypoints') return 'text/plain;charset=utf-8';
    return 'application/json';
  }

  function ioExportNote(format: MissionIoFormat, hasHome: boolean): string {
    if (format === 'kml') return '已导出 KML（只含带坐标的航点）';
    if (format === 'json') return '已保存 RGCS 任务文件';
    const name = format === 'qgc_plan' ? 'QGC .plan' : 'Mission Planner .waypoints';
    return hasHome ? '已导出 ' + name : '已导出 ' + name + '（当前无已知 home，已用首个带坐标任务项占位，海拔写 0）';
  }

  async function doExport(format: MissionIoFormat): Promise<void> {
    if (!ADVANCED_MISSION) return;
    ioBusy = true;
    ioNote = '';
    try {
      // QGC/MP 文件需要 planned home；已下载过任务时 remoteHome 是飞控真值。
      const home = missionState.remoteHome;
      const hasFileHome = home !== null || (format === 'qgc_plan' && missionState.qgc?.plannedHomePosition != null);
      const text = await requestMissionExport(format, home);
      const blob = new Blob([text], { type: ioMime(format) });
      downloadBlob(ioFileName(format), blob);
      ioNote = ioExportNote(format, hasFileHome);
      fileOpen = false;
    } catch (e) {
      ioNote = e instanceof Error ? e.message : String(e);
    } finally {
      ioBusy = false;
    }
  }

  function triggerImport(format: MissionIoFormat): void {
    if (!ADVANCED_MISSION) return;
    importFormat = format;
    fileEl?.click();
  }

  async function onImportFile(e: Event): Promise<void> {
    if (!ADVANCED_MISSION) return;
    const inp = e.currentTarget as HTMLInputElement;
    const f = inp.files?.[0];
    // 清掉 value：否则再选同一个文件不会触发 change（用户会以为"点了没反应"）
    inp.value = '';
    if (f === undefined) return;
    // 导入会整体替换本地草稿：有未上传改动时先说清楚
    if (missionState.touched && missionState.local.length > 0) {
      const ok = window.confirm('导入会替换当前本地草稿（尚未上传的改动会丢失）。继续？');
      if (!ok) return;
    }
    ioBusy = true;
    ioNote = '';
    try {
      const text = await f.text();
      const r = await requestMissionImport(importFormat, text);
      ioNote = r.note !== '' ? r.note : '已导入 ' + r.items.length + ' 个航点';
      fileOpen = false;
      refresh();
      map?.fitMission();
    } catch (err) {
      ioNote = err instanceof Error ? err.message : String(err);
    } finally {
      ioBusy = false;
    }
  }

  // ---------------------------------------------------------------------------
  // 任务模板（GAP 3.7）：按机型筛选 + 参数化生成，几何/校验都在 Rust mission::template
  // ---------------------------------------------------------------------------

  let tplOpen = $state(false);
  let tplVehicle = $state<'copter' | 'plane' | 'rover' | 'sub'>('copter');
  let tplId = $state('');
  let tplVals = $state<Record<string, number>>({});
  let tplBusy = $state(false);
  let tplNote = $state('');

  const TPL_VEHICLES: { k: 'copter' | 'plane' | 'rover' | 'sub'; label: string }[] = [
    { k: 'copter', label: '多旋翼' },
    { k: 'plane', label: '固定翼' },
    { k: 'rover', label: '地面车' },
    { k: 'sub', label: '水下' }
  ];

  /** 当前模板定义（与 snap.templates 同步；列表换机型/刷新后自动失效） */
  const tplDef = $derived(
    snap.templatesLoading || snap.templatesError !== '' ? null : (snap.templates.find((t) => t.id === tplId) ?? null)
  );

  /** 从飞控身份猜机型；没连飞控时默认多旋翼（用户可手动切） */
  function detectVehicleKind(): 'copter' | 'plane' | 'rover' | 'sub' {
    const v = currentVehicleInfo();
    if (v === null) return 'copter';
    const t = v.vehicle_type_name;
    if (t === 'FixedWing' || t.startsWith('Vtol')) return 'plane';
    if (t.includes('Rover') || t === 'SurfaceBoat') return 'rover';
    if (t.includes('Sub')) return 'sub';
    if (v.fw_name === 'ArduPlane') return 'plane';
    if (v.fw_name === 'ArduRover' || v.fw_name === 'ArduBoat') return 'rover';
    if (v.fw_name === 'ArduSub') return 'sub';
    return 'copter';
  }

  function openTemplates(): void {
    if (!ADVANCED_MISSION) return;
    tplOpen = !tplOpen;
    xformOpen = false;
    fileOpen = false;
    if (tplOpen) {
      tplNote = '';
      tplVehicle = detectVehicleKind();
      // 打开时重新拉目录：旧列表/旧选择立即作废，等新响应回来再展示
      tplId = '';
      tplVals = {};
      requestMissionTemplates(tplVehicle);
      refresh();
    }
  }

  function pickTplVehicle(v: 'copter' | 'plane' | 'rover' | 'sub'): void {
    if (!ADVANCED_MISSION || tplBusy) return;
    tplVehicle = v;
    tplId = '';
    tplVals = {};
    tplNote = '';
    requestMissionTemplates(v);
    refresh();
  }

  function selectTemplate(t: MissionTemplateInfo): void {
    if (!ADVANCED_MISSION || tplBusy) return;
    tplId = t.id;
    const vals: Record<string, number> = {};
    for (const p of t.params) vals[p.key] = p.default;
    tplVals = vals;
    tplNote = '';
  }

  async function applyTemplate(): Promise<void> {
    if (!ADVANCED_MISSION) return;
    const def = tplDef;
    if (def === null || tplBusy) return;
    if (missionState.touched && missionState.local.length > 0) {
      const ok = window.confirm('生成模板会替换当前本地草稿（尚未上传的改动会丢失）。继续？');
      if (!ok) return;
    }
    // 参考点：优先地图视野中心（用户刚平移到的位置）；用 mapView.ready 判断地图是否真的定位过，
    // 不能拿“坐标接近 (0,0)”当哨兵——赤道/本初子午线附近的合法坐标也会被误判为未定位
    let center: { lat: number; lon: number } | null = null;
    const mc = map?.center;
    if (mapView.ready && mc !== undefined && Number.isFinite(mc.lat) && Number.isFinite(mc.lon)) {
      center = mc;
    }
    if (center === null && missionState.remoteHome !== null) {
      center = { lat: missionState.remoteHome.lat, lon: missionState.remoteHome.lon };
    }
    if (center === null) {
      tplNote = '地图还没有定位到有效位置：先平移到目标区域，或连接飞控取得 home 再生成。';
      refresh();
      return;
    }
    // 参数校验：空串/未填/非有限数都提示并阻止提交，绝不 Number('')/Number(undefined) 静默变 0
    const values: Record<string, number> = {};
    for (const p of def.params) {
      const raw: unknown = tplVals[p.key];
      if (raw === undefined || raw === null || (typeof raw === 'string' && raw.trim() === '')) {
        tplNote = '请填写参数「' + p.label + '」';
        return;
      }
      const n = typeof raw === 'number' ? raw : Number(raw);
      if (!Number.isFinite(n)) {
        tplNote = '参数「' + p.label + '」必须是有效数字';
        return;
      }
      values[p.key] = n;
    }
    tplBusy = true;
    tplNote = '';
    refresh();
    try {
      const r = await requestMissionTemplateApply(def.id, tplVehicle, center, values);
      ioNote = '已生成 ' + r.items.length + ' 条任务项，仅替换本地草稿';
      tplOpen = false;
      refresh();
      map?.fitMission();
    } catch (err) {
      tplNote = err instanceof Error ? err.message : String(err);
    } finally {
      tplBusy = false;
      refresh();
    }
  }

  /**
   * 从飞控参数读估算速度/电池，读不到就传 0 —— Rust 侧会标"未知"并给默认值，
   * 不会拿默认值冒充飞控真值（proto/mission.md §6）。
   * ArduPilot 的 WPNAV_SPEED 是 cm/s（÷100），PX4 的 MPC_XY_VEL_MAX 已是 m/s。
   */
  function statsOptions(): {
    cruise_mps: number;
    climb_mps: number;
    descend_mps: number;
    capacity_mah: number;
    cruise_a: number;
  } {
    const px4 = readAutopilot() === AUTOPILOT_PX4;
    const pos = (names: string[], scale = 1): number => {
      for (const n of names) {
        const v = getParamValue(n);
        if (v !== null && Number.isFinite(v) && v > 0) return v * scale;
      }
      return 0;
    };
    return px4
      ? {
          cruise_mps: pos(['MPC_XY_VEL_MAX']),
          climb_mps: pos(['MPC_Z_VEL_MAX_UP']),
          descend_mps: pos(['MPC_Z_VEL_MAX_DN']),
          capacity_mah: pos(['BAT1_CAPACITY']),
          cruise_a: 0
        }
      : {
          cruise_mps: pos(['WPNAV_SPEED'], 0.01),
          climb_mps: pos(['WPNAV_SPEED_UP'], 0.01),
          descend_mps: pos(['WPNAV_SPEED_DN'], 0.01),
          capacity_mah: pos(['BATT_CAPACITY']),
          cruise_a: 0
        };
  }

  /** 上次成功提交（或正在等待）的统计签名；发送失败时清空，下轮 600ms 轮询会重试 */
  let lastStatsSig = '';

  /** 统计签名：航点几何 + home + 估算参数（巡航/爬升/下降/容量/电流）任何一项变了都要重算 */
  function statsSignature(): string {
    const home = missionState.remoteHome;
    const opts = statsOptions();
    const items = missionState.local
      .map((w) => w.command + ':' + w.lat.toFixed(6) + ',' + w.lon.toFixed(6) + ',' + w.alt.toFixed(1))
      .join('|');
    const homeSig = home === null ? 'none' : String(home.lat) + ',' + String(home.lon);
    const optSig = [opts.cruise_mps, opts.climb_mps, opts.descend_mps, opts.capacity_mah, opts.cruise_a]
      .map((v) => String(v))
      .join(',');
    return items + '||home:' + homeSig + '||opts:' + optSig;
  }

  function requestStats(): boolean {
    if (!ADVANCED_MISSION) return false;
    if (missionState.local.length === 0 || !snap.available) {
      lastStatsSig = '';
      return false;
    }
    const ok = requestMissionStats(statsOptions());
    if (!ok) lastStatsSig = '';
    return ok;
  }

  type XfOp = Parameters<typeof requestMissionTransform>[0];
  function doTransform(op: XfOp): void {
    if (!ADVANCED_MISSION || missionState.local.length === 0) return;
    const ok = requestMissionTransform(op);
    xfNote = ok ? '已提交，正在计算…' : '没有可用的连接';
    if (ok) xformOpen = false;
  }

  /** 统计结果的可显示文本 —— null 一律显示"—"，并说明为什么没有。 */
  const statView = $derived.by(() => {
    if (!ADVANCED_MISSION) return [];
    const s = snap.stats;
    if (s === null || s.waypoints === 0) return [];
    const fmtM = (m: number): string => (m >= 1000 ? (m / 1000).toFixed(2) + ' km' : Math.round(m) + ' m');
    const fmtT = (sec: number | null): string =>
      sec === null
        ? '—'
        : sec >= 3600
          ? Math.floor(sec / 3600) + 'h ' + Math.round((sec % 3600) / 60) + 'm'
          : sec >= 60
            ? Math.floor(sec / 60) + 'm ' + Math.round(sec % 60) + 's'
            : Math.round(sec) + 's';
    const rows: { k: string; v: string }[] = [
      { k: '航点', v: String(s.waypoints) },
      { k: '总距离', v: fmtM(s.distance_m) },
      { k: '预计时间', v: fmtT(s.time_s) }
    ];
    if (s.max_home_m !== null) rows.push({ k: '最远距 home', v: fmtM(s.max_home_m) });
    if (s.climb_m > 0 || s.descend_m > 0) {
      rows.push({ k: '爬升/下降', v: fmtM(s.climb_m) + ' / ' + fmtM(s.descend_m) });
    }
    if (s.batteries !== null && s.energy_mah !== null) {
      rows.push({
        k: '估算耗电',
        v: Math.round(s.energy_mah) + ' mAh · ' + s.batteries.toFixed(2) + ' 块'
      });
    }
    return rows;
  });

  const fieldNames = {
    command: '动作',
    frame: '高度基准',
    lat: '纬度',
    lon: '经度',
    alt: '高度 (m)',
    param1: 'P1',
    param2: 'P2',
    param3: 'P3',
    param4: 'P4',
    current: '当前项',
    autocontinue: '自动继续'
  };

  function diffValue(key: keyof typeof fieldNames, value: number | boolean): string {
    if (typeof value === 'boolean') return value ? '是' : '否';
    if (key === 'command') return CMD_NAMES[value] ?? String(value);
    if (key === 'frame') {
      const kind = [0, 5].includes(value)
        ? '海拔'
        : [3, 6].includes(value)
          ? '相对 Home'
          : [10, 11].includes(value)
            ? '相对地形'
            : 'Frame';
      return kind + ' (' + value + ')';
    }
    return key === 'lat' || key === 'lon' ? value.toFixed(7) : String(value);
  }

  const diff = $derived.by(() => {
    void rev;
    return diffWithRemote();
  });

  /**
   * 全任务的参数越界清单。
   *
   * 只看**已经写进航点**的值，不看卡片里还没「应用参数」的草稿——
   * 草稿不进任务，拿它挡上传会让用户莫名其妙。
   * missionState 是普通对象，靠 rev（refresh 里 ++）触发重算。
   */
  const badParams = $derived.by(() => {
    void rev;
    const out: string[] = [];
    for (const it of missionState.local) {
      const labels = paramLabels(it.command);
      const vals = [it.param1, it.param2, it.param3, it.param4];
      for (let i = 0; i < 4; i++) {
        if (labels[i] === '') continue;
        const err = checkParam(it.command, i, vals[i] ?? 0);
        if (err !== '') {
          out.push('#' + it.seq + ' ' + (CMD_NAMES[it.command] ?? String(it.command)) + ' · ' + labels[i] + '：' + err);
        }
      }
    }
    return out;
  });

  // ---- 瓦片离线缓存（public/sw.js 存在 CacheStorage，按 来源×等级 分桶）----
  let tileStats = $state<TileCacheStats>({
    total: 0,
    bytes: 0,
    sources: [],
    hits: 0,
    misses: 0,
    failed: 0,
    prefetched: 0
  });
  /** 操作后的短暂提示，3 秒自动消失 */
  let cacheNote = $state('');

  /**
   * 清空缓存必须**手打确认词**。
   *
   * 两步点击还是被误删过——按钮就在「更新瓦片」旁边，手一抖就进去了。
   * 而这些瓦片是「一个区域一个区域浏览出来」的，删掉不可撤销：现场没网时，
   * 那几片地就再也看不了了。所以改成打字确认：任何非刻意的点击都停在输入框前。
   *
   * 后端还会把目录移进 data/tiles/.trash 而不是直接删，误删也能手工捞回来。
   */
  const CLEAR_WORD = '清空';
  let clearOpen = $state(false);
  let clearWord = $state('');
  let clearBusy = $state(false);

  /**
   * 窄屏（手机横屏 / 小平板，< 1100 CSS px）：
   * 原来工具栏一排 9 个按钮，在 986 px 宽里会把地图本身挤成一条缝。
   * 所以窄屏只留「图源 + 瓦片数 + 跟随/回中」，任务相关（更新/下载/编辑/上传/清空）
   * 收进「⋯」里；航点列表在非编辑态也不显示（编辑才需要它和图并排）。
   */
  let narrow = $state(false);
  let toolsOpen = $state(false);

  onMount(() => {
    // 横屏手机：CSS 宽度约 986–1220、高度只有 ~549。只看宽度会在某些 1.5K 屏上漏判，
    // 所以再加一条「高度小于 700」——桌面窗口几乎没有这么矮的。
    const mq = window.matchMedia('(max-width: 1100px), (max-height: 700px)');
    const apply = () => {
      narrow = mq.matches;
    };
    apply();
    mq.addEventListener('change', apply);
    return () => mq.removeEventListener('change', apply);
  });

  function openClear(): void {
    clearWord = '';
    clearOpen = true;
  }

  function cancelClear(): void {
    clearOpen = false;
    clearWord = '';
  }

  async function doClear(): Promise<void> {
    if (clearWord.trim() !== CLEAR_WORD || clearBusy) return;
    clearBusy = true;
    const size = formatBytes(tileStats.bytes);
    const res = await clearTileCache();
    clearBusy = false;
    clearOpen = false;
    clearWord = '';
    cacheNote =
      res.removed > 0 ? '已移走 ' + res.removed + ' 张（' + size + '），可在 data/tiles/.trash 找回' : '本来就是空的';
    await refreshTileStats();
    window.setTimeout(() => (cacheNote = ''), 6000);
  }
  async function refreshTileStats(): Promise<void> {
    tileStats = await tileCacheStats();
  }
  onMount(() => {
    void refreshTileStats();
    // 10 秒刷一次就够：这是个「攒了多少」的直观量，不是精确统计。
    const t = window.setInterval(() => void refreshTileStats(), 10000);
    return () => window.clearInterval(t);
  });

  /** hover 明细：按来源列到等级 —— 用户能直接看出「哪一层占地方」 */
  const tileTip = $derived(
    [
      '磁盘缓存 ' + tileStats.total + ' 张 / ' + formatBytes(tileStats.bytes),
      '本次会话：命中 ' +
        tileStats.hits +
        ' · 回源 ' +
        tileStats.misses +
        ' · 失败 ' +
        tileStats.failed +
        ' · 预取 ' +
        tileStats.prefetched
    ]
      .concat(
        tileStats.sources.map(
          (s) =>
            s.site +
            ' ' +
            s.tiles +
            ' 张 · ' +
            s.levels.map((l) => (l.z < 0 ? 'z?' : 'z' + l.z) + ':' + l.tiles).join(' ')
        )
      )
      .join('\n')
  );

  const statusText = $derived(
    (() => {
      if (!snap.available) return '任务通道不可用（没有飞控可写：合成源 / 回放 / 离线）';
      if (snap.stage === 'running') return snap.dir + ' ' + snap.received + ' / ' + (snap.total > 0 ? snap.total : '?');
      if (snap.stage === 'failed' && snap.error !== '') return '失败：' + snap.error;
      if (snap.error !== '') return snap.error;
      return '';
    })()
  );

  // ---- 姿态仪画中画 ----
  //
  // 为什么嵌在地图上而不是单独一块面板：地形/航点/姿态是**同一眼要看的东西**
  // （"现在机身什么姿态、相对这条航线偏没偏"），分成上下两块面板就得来回瞟。
  // 单列布局下更明显：一块 HUD 面板要占 460px，等于把地图挤成一条。
  //
  // 用独立 canvas 而不是在地图上直接画：hud.ts 的 render 会 fillRect 整幅清屏，
  // 和地图共用一个画布只能二选一。独立画布的开销（148×148）可以忽略。
  //
  // pointer-events: none —— 它是纯显示，不能挡住地图的拖动与缩放。
  let hudEl: HTMLCanvasElement | undefined = $state();
  /** 面板配置里可以关掉（config.mapHud === false） */
  const hudOn = $derived(config.mapHud !== false && !edit);

  $effect(() => {
    // 读一次让依赖建立：hudOn 从 true -> false 时要停掉 rAF
    if (!hudOn || editor || !hudEl) return;
    const h = createHud(hudEl, {
      // 地图浮窗显示航向、姿态角、地速/空速、垂直速度、高度和底部飞行状态。
      config: {
        ...HUD_CONFIG_DEFAULT,
        attitudeReadoutStrip: true,
        speedTape: true,
        altTape: true,
        headingTape: true,
        statusLink: true,
        statusEkf: true,
        statusVibe: false
      }
    });
    h.start();
    return () => h.stop();
  });
</script>

<svelte:window
  onkeydown={onWindowKeydown}
  onpointerdown={(e) => {
    if (ctxMenu && e.target instanceof Element && !e.target.closest('.ctxmenu')) ctxMenu = null;
  }}
/>

<div class="mp" class:edit>
  <div class="bar">
    <!-- 任务文件选择器：点击「打开」时由 triggerImport 记住按 json/kml/qgc_plan/mp_waypoints 解析 -->
    {#if ADVANCED_MISSION}
      <input
        bind:this={fileEl}
        class="filein"
        type="file"
        accept=".json,.kml,.plan,.waypoints,application/json,application/vnd.google-earth.kml+xml,text/plain"
        onchange={onImportFile}
      />
    {/if}
    <!--
      地图源选择：改 config.provider 会持久化到布局里。

      **必须是受控 select（value 绑定到"当前真正在用的 provider"）**：
      原来只在 option 上写 selected={config.provider === pv.id}，布局里没存 provider 时
      一个都不匹配，浏览器默认显示第一项（OSM），而地图实际用的是 amap-road ——
      用户会以为"下拉里只有一个源"或者"选了没用"。
    -->
    <!-- 原生 select 由 studio/fancySelect.ts 全局接管（自绘浮层），这里不写死样式 -->
    <select
      class="src"
      title="地图源（混合图 = 底图 + 透明注记层）。中国境内必须选 GCJ-02 的源，否则位置整体偏移约 500 m"
      value={map?.provider.id ?? config.provider ?? ''}
      onchange={(e) => setConfig({ provider: (e.currentTarget as HTMLSelectElement).value })}
    >
      {#each PROVIDERS as pv (pv.id)}
        <option value={pv.id}>{pv.name}{pv.overlayTemplate && !pv.name.includes('混合') ? '（混合）' : ''}</option>
      {/each}
    </select>
    {#if !isPx4Now()}
      <button class="tb" class:on={layersOpen} aria-expanded={layersOpen} onclick={() => (layersOpen = !layersOpen)}>
        图层
      </button>
    {/if}
    {#if trackCount > 0}
      <!-- 数据源：飞控实时 / 日志航迹 / 两者。没有日志时整组不出现（不占位置） -->
      <span class="seg" title="地图上画哪份数据：飞控实时轨迹 / 日志航迹 / 两者">
        <button class="tbb" class:on={dataSource === 'live'} onclick={() => setDataSource('live')}> 实时 </button>
        <button class="tbb" class:on={dataSource === 'log'} onclick={() => setDataSource('log')}> 日志 </button>
        <button class="tbb" class:on={dataSource === 'both'} onclick={() => setDataSource('both')}> 两者 </button>
        <span class="dots">{trackCount} 点</span>
      </span>
    {/if}
    {#if cacheNote !== ''}<span class="cnote">{cacheNote}</span>{/if}

    {#if clearOpen}
      <!-- 清空确认面板。刻意做成「打不开就跑不掉」：不输入确认词，删除按钮是灰的 -->
      <div class="clearpop" role="dialog" aria-label="清空瓦片缓存">
        <div class="cptitle">清空瓦片缓存</div>
        <div class="cpwarn">
          将移走 <b>{tileStats.total}</b> 张 / <b>{formatBytes(tileStats.bytes)}</b>。
          这些瓦片是按你浏览过的区域一张张下载的，重新攒回来要重新浏览一遍—— 现场没网时等于那几片地看不了了。
        </div>
        <div class="cprow">
          <span>输入 <code>{CLEAR_WORD}</code> 确认</span>
          <input
            class="cpin"
            bind:value={clearWord}
            placeholder={CLEAR_WORD}
            autocomplete="off"
            onkeydown={(e) => {
              if (e.key === 'Enter') void doClear();
              if (e.key === 'Escape') cancelClear();
            }}
          />
        </div>
        <div class="cpbtns">
          <button class="tbb" onclick={cancelClear}>取消</button>
          <button
            class="tbb danger"
            disabled={clearWord.trim() !== CLEAR_WORD || clearBusy}
            onclick={() => void doClear()}
          >
            {clearBusy ? '处理中…' : '移走 ' + tileStats.total + ' 张'}
          </button>
        </div>
      </div>
    {/if}
    {#if !editor}
      {#if map?.tileBounds}
        <button
          class="tb"
          class:on={offlineOpen}
          aria-expanded={offlineOpen}
          onclick={() => (offlineOpen = !offlineOpen)}
        >
          离线地图
        </button>
      {/if}
      <!-- 瓦片缓存计数。**单击不清空**：打开确认面板，要手打「清空」两个字才执行 -->
      <button
        class="tb cache"
        class:armed={clearOpen}
        title={tileTip + '\n\n点击查看/管理缓存（清空需要手动输入确认词）'}
        onclick={() => (clearOpen ? cancelClear() : openClear())}
      >
        缓存 {tileStats.total}
      </button>
    {/if}
    {#if tileErrors}
      <button class="tb" onclick={() => map?.retryFailed?.()}>底图失败 {tileErrors} · 重试</button>
    {:else if loading}
      <span class="plan-tip">底图加载中 {loading}</span>
    {/if}
    {#if edit && !editor}
      <button class="tb" disabled={!canUndo || snap.stage === 'running'} onclick={() => historyStep(false)}>
        撤销
      </button>
      <button class="tb" disabled={!canRedo || snap.stage === 'running'} onclick={() => historyStep(true)}>重做</button>
    {/if}
    {#if editor}
      {#if editor.radius != null}
        <span class="plan-tip">半径草稿 {editor.radius} m</span>
        <span class="plan-help">{snap.hasHome ? '点击地图或拖动圆边调整' : '缺少 Home，请先在地图页下载任务'}</span>
      {:else}
        <span class="plan-tip">
          {editor.kind === 'survey' ? '测绘区域' : editor.kind === 'fence' ? '多边形' : '集结点'} · {editor.kind ===
          'survey'
            ? editor.points.length + ' 个顶点'
            : editor.busy
              ? '同步中'
              : editor.dirty
                ? '未上传'
                : '编辑'}
        </span>
        <button
          class="tb"
          disabled={editor.busy || (!editor.dirty && editor.kind !== 'survey')}
          onclick={() => editor?.undo(false)}
        >
          撤销
        </button>
        <button
          class="tb"
          disabled={editor.busy || (!editor.dirty && editor.kind !== 'survey')}
          onclick={() => editor?.undo(true)}
        >
          重做
        </button>
        <span class="plan-help">单击添加 · 拖动移动 · 右键管理</span>
      {/if}
    {:else}
      <!--- 窄屏：任务相关的五个按钮默认收起，点「⋯」展开 --->
      {#if narrow}
        <button
          class="tb"
          class:on={toolsOpen}
          title="任务工具：更新瓦片 / 下载 / 编辑 / 上传 / 清空"
          onclick={() => (toolsOpen = !toolsOpen)}
        >
          ⋯
        </button>
      {/if}
      <!-- 内容更新：不删缓存，只把它标成过期，下次浏览同区域后台重拉 -->
      {#if !narrow || toolsOpen}
        <button
          class="tb"
          title="让已缓存的瓦片下次浏览时后台重新下载（地图源更新后用它；不会立刻清空画面）"
          onclick={() => {
            void refreshTileCache();
            cacheNote = '已标记过期，下次浏览时后台更新';
            window.setTimeout(() => (cacheNote = ''), 3000);
          }}
        >
          更新瓦片
        </button>
        <button
          class="tb"
          disabled={!snap.available || snap.stage === 'running'}
          onclick={() => {
            if (snap.touched && !window.confirm('下载会替换当前未上传的本地草稿，继续？')) return;
            requestDownload();
            refresh();
          }}
        >
          下载
        </button>
        <button
          class="tb"
          class:on={edit}
          disabled={!snap.available}
          onclick={() => {
            edit = !edit;
            if (!edit) cancelRoiTool();
          }}
        >
          编辑
        </button>
        {#if ADVANCED_MISSION}
          <!-- ROI 地图工具：激活后在地图上单击选点，生成/更新一条 DO_SET_ROI(201) 任务项 -->
          <button
            class="tb roi"
            class:on={roiActive}
            disabled={!snap.available || !edit}
            title="{!snap.available || !edit
              ? 'ROI 工具需要任务通道可用并先开启「编辑」'
              : 'ROI 地图工具：点击地图选择兴趣点位置（DO_SET_ROI 201）；再次点击更新同一条 ROI'}}"
            onclick={toggleRoiTool}
          >
            ◎ ROI
          </button>
          <!-- 任务模板：按机型筛选 + 参数化生成（几何/校验在 Rust mission::template） -->
          <button
            class="tb"
            class:armed={tplOpen}
            title="按机型挑选航线模板生成任务（计算在服务端）"
            onclick={openTemplates}
          >
            模板
          </button>
          <button
            class="tb"
            onclick={() => {
              surveyOpen = true;
              tplOpen = xformOpen = fileOpen = layersOpen = false;
              missionState.selected = 0;
              map?.setFollow(false);
              refresh();
            }}
          >
            测绘
          </button>
          <!-- 几何变换：整条航线一起平移/旋转/缩放/改高度，计算在 Rust -->
          <button
            class="tb"
            class:armed={xformOpen}
            disabled={!snap.available || !edit || snap.localCount === 0}
            title="批量变换整条航线（平移/旋转/缩放/改高度），计算在服务端"
            onclick={() => {
              xformOpen = !xformOpen;
              fileOpen = false;
              tplOpen = false;
            }}
          >
            变换
          </button>
          <button
            class="tb"
            class:armed={fileOpen}
            title="打开/保存任务文件，或导入导出 KML / QGC .plan / MP .waypoints（解析与生成在服务端）"
            onclick={() => {
              fileOpen = !fileOpen;
              xformOpen = false;
              tplOpen = false;
            }}
          >
            文件
          </button>
        {/if}
        <!-- 参数越界时连上传按钮一起禁用：那段参数在飞控眼里就是命令，发出去没人再拦 -->
        <button
          class="tb warn"
          disabled={!snap.available || !edit || badParams.length > 0}
          title={badParams.length > 0 ? '参数越界：' + String(badParams[0]) + '（先修好再上传）' : ''}
          onclick={onUploadClick}
        >
          上传
        </button>
      {/if}
      <span class="grow"></span>
      {#if snap.localCount && !editor}
        <button
          class="tb"
          title="缩放至整条航线，退出跟随"
          onclick={() => {
            map?.fitMission();
            refreshDebug();
          }}
        >
          全航线
        </button>
      {/if}
      <!-- 飞机居中 / 跟随：飞行时最常用的两个动作，放工具栏右侧固定位置 -->
      <button
        class="tb"
        class:on={mapDebug.follow}
        title="视角锁定飞机（拖动地图会自动取消）"
        onclick={() => {
          map?.setFollow(!mapDebug.follow);
          refreshDebug();
        }}
      >
        跟随
      </button>
      <button
        class="tb"
        title="把飞机移回地图中心（不改变跟随状态）"
        onclick={() => {
          map?.centerOnAircraft();
          refreshDebug();
        }}
      >
        回中
      </button>
      {#if !narrow || toolsOpen}
        <button
          class="tb"
          disabled={!snap.available || !edit}
          onclick={() => {
            clearLocal();
            refresh();
          }}
        >
          清空
        </button>
      {/if}
      <span class="grow"></span>
      <span class="cnt">
        本地 <b>{snap.localCount}</b> / 飞控 <b>{snap.remoteCount}</b>
        {#if snap.hasHome}<span class="home">H</span>{/if}
        {#if snap.touched}<span class="dirty">未上传改动</span>{/if}
      </span>

      {#if ADVANCED_MISSION && xformOpen}
        <!-- 变换面板。无坐标的动作不动（飞控本来就不读它们的经纬度）。
           中心：有 home 用 home，否则用带坐标航点的质心（Rust 侧决定）。 -->
        <div class="xform" role="dialog" aria-label="航线几何变换">
          <div class="xf-h">
            <b>航线变换</b>
            <span class="grow"></span>
            <button class="wc-x" title="关闭" onclick={() => (xformOpen = false)}>×</button>
          </div>
          <div class="xf-tip">整体作用于全部航点；RTL/降落/跳转/延时等无坐标动作不动。</div>
          <div class="xf-row">
            <span>平移</span>
            <label>北 <input type="number" bind:value={xfNorth} /><i>m</i></label>
            <label>东 <input type="number" bind:value={xfEast} /><i>m</i></label>
            <button
              class="tbb"
              onclick={() => doTransform({ kind: 'translate', north_m: Number(xfNorth), east_m: Number(xfEast) })}
            >
              应用
            </button>
          </div>
          <div class="xf-row">
            <span>旋转</span>
            <label>角度 <input type="number" bind:value={xfDeg} /><i>° 顺时针</i></label>
            <button class="tbb" onclick={() => doTransform({ kind: 'rotate', deg: Number(xfDeg) })}>应用</button>
          </div>
          <div class="xf-row">
            <span>缩放</span>
            <label>倍数 <input type="number" step="0.1" bind:value={xfFactor} /></label>
            <button class="tbb" onclick={() => doTransform({ kind: 'scale', factor: Number(xfFactor) })}>应用</button>
          </div>
          <div class="xf-row">
            <span>高度</span>
            <select bind:value={xfAltMode}>
              <option value="set">设为</option>
              <option value="offset">增减</option>
            </select>
            <label><input type="number" bind:value={xfAlt} /><i>m</i></label>
            <button
              class="tbb"
              onclick={() =>
                doTransform({
                  kind: 'altitude',
                  mode: xfAltMode,
                  value: Number(xfAlt)
                })}
            >
              应用
            </button>
          </div>
          {#if xfNote !== ''}<div class="xf-note">{xfNote}</div>{/if}
          <div class="xf-tip dim">变换只改本地草稿，要生效仍需「上传」。</div>
        </div>
      {/if}

      {#if ADVANCED_MISSION && fileOpen}
        <!-- 任务文件 / KML / QGC / MP 入口。解析与生成都在 Rust mission::io，
           这里只负责选文件、下载 Blob。 -->
        <div class="xform filemenu" role="dialog" aria-label="任务文件">
          <div class="xf-h">
            <b>任务文件</b>
            <span class="grow"></span>
            <button class="wc-x" title="关闭" onclick={() => (fileOpen = false)}>×</button>
          </div>
          <div class="xf-tip">
            RGCS 任务文件保存航点、动作和参数。QGC 的规划 Home、围栏和集结点作为工程附件随 .plan 导出。
          </div>
          <div class="xf-row">
            <span>任务</span>
            <button class="tbb" disabled={ioBusy} onclick={() => void doExport('json')}>保存 .json</button>
            <button class="tbb" disabled={ioBusy} onclick={() => triggerImport('json')}>打开 .json</button>
          </div>
          <div class="xf-row">
            <span>KML</span>
            <button class="tbb" disabled={ioBusy} onclick={() => void doExport('kml')}>导出 KML</button>
            <button class="tbb" disabled={ioBusy} onclick={() => triggerImport('kml')}>导入 KML</button>
          </div>
          <div class="xf-row">
            <span>QGroundControl</span>
            <button class="tbb" disabled={ioBusy} onclick={() => void doExport('qgc_plan')}>导出 .plan</button>
            <button class="tbb" disabled={ioBusy} onclick={() => triggerImport('qgc_plan')}>导入 .plan</button>
          </div>
          <div class="xf-row">
            <span>Mission Planner</span>
            <button class="tbb" disabled={ioBusy} onclick={() => void doExport('mp_waypoints')}>导出 .waypoints</button>
            <button class="tbb" disabled={ioBusy} onclick={() => triggerImport('mp_waypoints')}>导入 .waypoints</button>
          </div>
          {#if ioBusy}<div class="xf-tip">正在处理…</div>{/if}
          {#if ioNote !== ''}<div class="xf-note">{ioNote}</div>{/if}
          <div class="xf-tip dim">文件导入更新本地草稿。飞控任务、围栏与集结点在各自入口管理。</div>
        </div>
      {/if}

      {#if ADVANCED_MISSION && tplOpen}
        <!-- 任务模板：目录由 Rust mission::template 按机型筛选，生成也由 Rust 算几何 -->
        <div class="xform filemenu tplmenu" role="dialog" aria-label="任务模板">
          <div class="xf-h">
            <b>任务模板</b>
            <span class="grow"></span>
            <button class="wc-x" title="关闭" onclick={() => (tplOpen = false)}>×</button>
          </div>
          <div class="xf-row">
            <span>机型</span>
            {#each TPL_VEHICLES as v (v.k)}
              <button class="tbb" class:on={tplVehicle === v.k} disabled={tplBusy} onclick={() => pickTplVehicle(v.k)}>
                {v.label}
              </button>
            {/each}
          </div>
          {#if snap.templatesLoading}
            <div class="xf-tip">正在读取模板…</div>
          {:else if snap.templatesError !== ''}
            <div class="xf-note">{snap.templatesError}</div>
          {:else if snap.templates.length === 0}
            <div class="xf-tip">这个机型暂时没有模板。</div>
          {:else}
            <div class="tpl-list">
              {#each snap.templates as t (t.id)}
                <button
                  class="tpl-item"
                  title={t.summary}
                  class:on={tplId === t.id}
                  disabled={tplBusy}
                  onclick={() => selectTemplate(t)}
                >
                  <b>{t.name}</b>
                </button>
              {/each}
            </div>
          {/if}
          {#if tplDef !== null}
            <div class="xf-tip">{tplDef.summary}</div>
            {#each tplDef.params as p (p.key)}
              <label class="xf-row">
                <span>{p.label}{p.unit === '' ? '' : '（' + p.unit + '）'}</span>
                <input type="number" step={p.integer ? 1 : 'any'} min={p.min} max={p.max} bind:value={tplVals[p.key]} />
              </label>
            {/each}
            <div class="xf-row">
              <span></span>
              <button class="tbb" disabled={tplBusy} onclick={() => void applyTemplate()}>
                {tplBusy ? '生成中…' : '生成航线'}
              </button>
            </div>
          {/if}
          {#if tplDef !== null || snap.templates.length > 0}
            <div class="xf-tip dim">参考点 = 地图当前中心（或 home）。生成会替换本地草稿，要生效仍需「上传」。</div>
          {/if}
          {#if tplNote !== ''}<div class="xf-note">{tplNote}</div>{/if}
        </div>
      {/if}
    {/if}
  </div>

  {#if layersOpen && !isPx4Now()}
    <div class="layerbar">
      <label>
        <input
          type="checkbox"
          checked={showFence}
          disabled={editor?.kind === 'fence'}
          onchange={(e) => setConfig({ showFence: e.currentTarget.checked })}
        />地理围栏
      </label>
      <button
        class="tb"
        disabled={!layerStatus.fence.available || layerStatus.fence.busy}
        onclick={() => {
          requestFenceGet();
          refresh();
        }}
      >
        {layerStatus.fence.busy ? '同步中' : '读取围栏'}
      </button>
      <span>
        {#if layerStatus.fence.dirty}草稿 · {layerStatus.fence.count} 个顶点
        {:else if layerStatus.fence.error}{layerStatus.fence.error}
        {:else if !layerStatus.fence.available}离线
        {:else if layerStatus.fence.busy}读取中
        {:else if layerStatus.fence.stage === 'idle' && !layerStatus.fence.count}未读取
        {:else}{layerStatus.fence.count} 个顶点{/if}
      </span>
      <label>
        <input
          type="checkbox"
          checked={showRally}
          disabled={editor?.kind === 'rally'}
          onchange={(e) => setConfig({ showRally: e.currentTarget.checked })}
        />集结点
      </label>
      <button
        class="tb"
        disabled={!layerStatus.rally.available || layerStatus.rally.busy}
        onclick={() => {
          requestRallyGet();
          refresh();
        }}
      >
        {layerStatus.rally.busy ? '同步中' : '读取集结点'}
      </button>
      <span>
        {#if layerStatus.rally.dirty}草稿 · {layerStatus.rally.count} 个点
        {:else if layerStatus.rally.error}{layerStatus.rally.error}
        {:else if !layerStatus.rally.available}离线
        {:else if layerStatus.rally.busy}读取中
        {:else if layerStatus.rally.stage === 'idle' && !layerStatus.rally.count}未读取
        {:else}{layerStatus.rally.count} 个点{/if}
      </span>
      {#if editor}<span>编辑中的图层保持显示</span>{/if}
    </div>
  {/if}
  {#if layersOpen}
    <!-- 空中交通图层与固件无关：开启才订阅 ADS-B / Remote ID 的 raw 帧 -->
    <div class="layerbar">
      <label>
        <input
          type="checkbox"
          checked={showTraffic}
          onchange={(e) => setConfig({ showTraffic: e.currentTarget.checked })}
        />空中交通（ADS-B / Remote ID）
      </label>
      {#if showTraffic}<span>开启后订阅交通报文并在地图上画青色菱形</span>{/if}
    </div>
  {/if}
  {#if ADVANCED_MISSION && roiActive}
    <!-- ROI 激活提示条：洋红配色与地图上的 ROI 靶环一致，明确当前点击会放到任务里。 -->
    <div class="roitool" role="region" aria-label="ROI 地图工具">
      <span class="roi-ic">◎</span>
      <b>ROI 选点</b>
      <span class="roi-msg">点击地图选择 ROI 位置；再次点击会更新同一条 ROI（不叠加）。</span>
      <label class="roi-alt">
        高度
        <input
          type="number"
          step="1"
          min="-100"
          max="10000"
          value={roiAlt}
          oninput={(e) => (roiAlt = (e.currentTarget as HTMLInputElement).value)}
        />
        <i>m（相对 home）</i>
      </label>
      <button class="tbb roi-cancel" onclick={cancelRoiTool}>取消 <kbd>Esc</kbd></button>
      {#if roiNote !== ''}<div class="roi-note">{roiNote}</div>{/if}
    </div>
  {/if}

  {#if ioNote && !fileOpen}
    <div class="note file-result" role="status">
      <span>{ioNote}</span>
      <button class="wc-x" aria-label="关闭文件提示" onclick={() => (ioNote = '')}>×</button>
    </div>
  {/if}

  {#if statusText !== ''}
    <div class="note" class:err={snap.stage === 'failed' || snap.error !== ''} class:run={snap.stage === 'running'}>
      {statusText}
    </div>
  {/if}

  {#if hover !== '' && edit}
    <div class="hover">{hover}</div>
  {/if}

  <div class="body">
    {#if surveyOpen}
      <SurveyPlanner
        bind:editor={surveyEditor}
        transferring={snap.stage === 'running'}
        close={() => {
          surveyOpen = false;
          surveyEditor = undefined;
        }}
        apply={(items) => {
          rememberRoute();
          missionState.local = items.map((item, index) => ({ ...item, seq: index + 1 }));
          missionState.selected = 0;
          missionState.touched = true;
          surveyOpen = false;
          surveyEditor = undefined;
          edit = true;
          ioNote = '测绘航线已写入本地草稿 · 请单独检查起降、转场和返航';
          refresh();
          requestAnimationFrame(() => map?.fitMission());
        }}
      />
    {/if}
    <!-- 航点列表：MP 的航点管理就是左边一张表、右边一张图。
         列表与地图双向联动：点行选中并居中，点图上的点选中对应行。 -->
    <div class="wplist" class:hide-list={!!editor}>
      <div class="wl-h">
        <b>航点</b>
        <span class="grow"></span>
        <span class="wl-n">{snap.localCount}</span>
        {#if snap.localCount}
          <button
            class="tb"
            class:on={routeOpen}
            onclick={() => {
              routeOpen = !routeOpen;
              speedMode = false;
              picked = [];
              boxing = false;
              box = null;
              lastSeq = snap.localCount;
              batchNote = '';
            }}
          >
            航线预览
          </button>
        {/if}
      </div>
      {#if routeOpen && snap.localCount}
        <div class="route-preview">
          {#if crossings.length}
            <div class="crossings">直线航段触及多边形围栏 · 终点 #{crossings.join('、#')}</div>
          {:else if !checkedGeometry}
            <span>无可核对的多边形围栏</span>
          {:else}
            <span>直线航段未触及多边形边界</span>
          {/if}
          {#if edit && snap.items.some((i) => i.command === 178)}
            <div class="range">
              <button
                class="tb"
                class:on={!speedMode}
                onclick={() => {
                  speedMode = false;
                  batchNote = '';
                }}
              >
                高度
              </button>
              <button
                class="tb"
                class:on={speedMode}
                onclick={() => {
                  speedMode = true;
                  picked = [];
                  box = null;
                  boxing = false;
                  batchNote = '';
                }}
              >
                变速指令
              </button>
            </div>
          {/if}
          {#if edit && speedMode && snap.items.some((i) => i.command === 178)}
            <div class="range">
              <input type="number" aria-label="改速起始序号" min="1" max={snap.localCount} bind:value={firstSeq} />至
              <input
                type="number"
                aria-label="改速截止序号"
                min={firstSeq}
                max={snap.localCount}
                bind:value={lastSeq}
              />
            </div>
            <div class="range">
              <select aria-label="批量速度类型" bind:value={speedType}>
                {#each ['空速', '地速', '爬升', '下降'] as label, index (label)}
                  <option value={index}>{label}</option>
                {/each}
              </select>
              <input type="number" aria-label="批量速度" step="any" placeholder="m/s" bind:value={batchSpeed} />
              <button class="tb" disabled={!speedRows.length || !snap.available} onclick={applyBatchSpeed}>改速</button>
            </div>
            <span>仅修改已有指令的 P2，速度持续到下一次变速。</span>
            {#if batchSpeed !== undefined}
              <b>{speedRows.length ? '将修改 #' + speedRows.join('、#') : '范围内没有匹配的变化'}</b>
            {:else}
              {batchNote}
            {/if}
          {:else if profile}
            <b>相对 Home · {profile.low.toFixed(1)} 至 {profile.high.toFixed(1)} m</b>
            <svg viewBox="0 0 200 56" role="img" aria-label="按普通航点顺序显示相对高度">
              <path d="M4 6H196 M4 28H196 M4 50H196" stroke="#2e4659" />
              <polyline points={profile.line} fill="none" stroke="#57dbbf" stroke-width="2.5" />
            </svg>
            <span>按航点顺序 · 仅相对高度普通航点</span>
            {#if edit}
              <div class="range">
                <button
                  class="tb"
                  class:on={boxing}
                  onclick={() => {
                    boxing = !boxing;
                    box = null;
                  }}
                >
                  {boxing ? '取消框选' : '框选'}
                </button>
                <button class="tb" disabled={!picked.length} onclick={() => (picked = [])}>
                  清除 ({picked.length})
                </button>
              </div>
              {#if !picked.length}
                <div class="range">
                  <input type="number" aria-label="起始序号" min="1" max={snap.localCount} bind:value={firstSeq} />至
                  <input
                    type="number"
                    aria-label="截止序号"
                    min={firstSeq}
                    max={snap.localCount}
                    bind:value={lastSeq}
                  />
                </div>
              {/if}
              <div class="range">
                <input type="number" aria-label="批量相对高度" placeholder="高度 m" bind:value={batchMeters} />
                <button
                  class="tb"
                  disabled={boxing || !snap.available || batchMeters === undefined}
                  onclick={applyBatchAltitude}
                >
                  批量改高
                </button>
              </div>
              {batchNote}
            {/if}
          {:else}当前任务无相对高度普通航点{/if}
        </div>
      {/if}
      {#if edit && selected > 0 && snap.localCount > 1}
        <div class="range">
          <span>#{selected}</span>
          <button class="tb" disabled={selected <= 1} onclick={() => reorder(selected, selected - 1)}>上移</button>
          <button class="tb" disabled={selected >= snap.localCount} onclick={() => reorder(selected, selected + 1)}>
            下移
          </button>
        </div>
      {/if}
      <div class="wl-scroll" bind:this={waypointList}>
        {#each snap.items as it (it.seq)}
          <div
            class="wl-row"
            draggable={edit && snap.available}
            ondragstart={() => (draggingSeq = it.seq)}
            ondragend={() => (draggingSeq = 0)}
            ondragover={(e) => {
              if (draggingSeq) e.preventDefault();
            }}
            ondrop={(e) => {
              e.preventDefault();
              reorder(draggingSeq, it.seq);
              draggingSeq = 0;
            }}
            class:sel={selected === it.seq}
            class:roi={it.command === ROI_COMMAND}
            role="button"
            tabindex="0"
            onclick={() => selectWp(it.seq)}
            onkeydown={(e) => {
              if (e.key === 'Enter' || e.key === ' ') selectWp(it.seq);
            }}
          >
            {#if routeOpen && edit && !speedMode && isRelativeWaypoint(it)}
              <input
                type="checkbox"
                aria-label={'选择航点 ' + it.seq}
                checked={picked.includes(it.seq)}
                onclick={(e) => e.stopPropagation()}
                onkeydown={(e) => e.stopPropagation()}
                onchange={(e) =>
                  (picked = e.currentTarget.checked ? [...picked, it.seq] : picked.filter((n) => n !== it.seq))}
              />
            {/if}
            <span class="wl-seq">{it.seq}</span>
            <span class="wl-cmd" title={CMD_NAMES[it.command] ?? String(it.command)}>
              {CMD_NAMES[it.command] ?? it.command}
            </span>
            <!--
              **不带坐标的命令不显示经纬度**。
              DO_ 系（改变速/延时/设舵机…）的 mission item 里 lat/lon 是 0，
              照原样打出来就是 `0.00000 / 0.00000`——
              用户会以为这一项在大西洋上，而且会疑惑「为什么它不飞过去」。
              显示 `—` 并在 title 里说明原因。
            -->
            {#if coordsUsed(it.command).lat}
              <span class="wl-alt">{it.alt.toFixed(0)}m</span>
              <span class="wl-ll">{it.lat.toFixed(5)}<br />{it.lon.toFixed(5)}</span>
            {:else}
              <span class="wl-alt dimmed" title={coordTooltip(it.command)}>—</span>
              <!-- 别只写「无坐标」：DO_ 系是到上一个航点才触发，返航/降落/跳转又各不相同 -->
              <span class="wl-ll dimmed">{coordTag(it.command)}</span>
            {/if}
          </div>
        {/each}
        {#if snap.items.length === 0}
          <div class="wl-empty">
            {#if edit}双击地图空白处添加航点，点击航段上的 ＋ 插入中点{:else}点「编辑」后可以增加/移动航点{/if}
          </div>
        {/if}
      </div>
      <!-- 任务统计：Rust mission::stats 算的，前端只画。航点一变就自动重算。 -->
      {#if ADVANCED_MISSION && statView.length > 0}
        <div class="wl-stats" title={snap.stats?.note ?? ''}>
          <div class="wst-h">
            <b>任务统计</b>
            <button class="wst-r" title="重新计算（速度/电池来自飞控参数）" onclick={requestStats}>↻</button>
          </div>
          <div class="wst-grid">
            {#each statView as row (row.k)}
              <span class="wst-k">{row.k}</span>
              <span class="wst-v">{row.v}</span>
            {/each}
          </div>
          {#if snap.stats?.note}<div class="wst-note">{snap.stats.note}</div>{/if}
        </div>
      {/if}
      {#if missionState.remoteHome !== null}
        <div class="wl-home" title="起飞点（seq=0，不可编辑）">
          <span class="wl-seq h">H</span>
          <span class="wl-ll">
            {missionState.remoteHome.lat.toFixed(5)}<br />{missionState.remoteHome.lon.toFixed(5)}
          </span>
        </div>
      {/if}
    </div>

    <div class="cw" bind:this={cwEl}>
      <canvas bind:this={el}></canvas>
      {#if offlineOpen && map && !editor}
        {#key config.provider}
          <OfflineMap {map} close={() => (offlineOpen = false)} />
        {/key}
      {/if}
      {#if boxing && edit && !editor}
        <div
          class="box-tool"
          role="application"
          aria-label="拖动框选航点"
          onpointerdown={(e) => {
            e.currentTarget.setPointerCapture(e.pointerId);
            box = { x: e.offsetX, y: e.offsetY, endX: e.offsetX, endY: e.offsetY };
          }}
          onpointermove={(e) => {
            if (box) {
              box.endX = e.offsetX;
              box.endY = e.offsetY;
            }
          }}
          onpointerup={endBox}
          onpointercancel={() => {
            box = null;
            boxing = false;
          }}
        >
          {#if box}
            <div
              style:left={Math.min(box.x, box.endX) + 'px'}
              style:top={Math.min(box.y, box.endY) + 'px'}
              style:width={Math.abs(box.x - box.endX) + 'px'}
              style:height={Math.abs(box.y - box.endY) + 'px'}
            ></div>
          {/if}
        </div>
      {/if}

      {#if hudOn && !editor}
        <div class="hud-pip" title="姿态仪（画中画）">
          <canvas bind:this={hudEl}></canvas>
        </div>
      {/if}

      <!-- 右键菜单。定位用屏幕坐标（地图可能还跟着飞机动），
           但发命令用地理坐标——两样都要。 -->
      {#if ruler.length}
        <button class="ruler" onclick={() => (ruler = [])} title="清除测距">
          {measured || '右键选择测距终点'} ×
        </button>
      {/if}
      {#if ctxMenu !== null}
        {@const point = ctxMenu}
        <div class="ctxmenu" use:measureMenu style:left={menuPos.left} style:top={menuPos.top}>
          <div class="ctxcoord">{ctxMenu.lat.toFixed(6)}, {ctxMenu.lon.toFixed(6)}</div>
          <button class="ctxitem" onclick={copyPosition}>复制坐标</button>
          <button
            class="ctxitem"
            onclick={() => {
              map?.centerOn(point.lat, point.lon);
              ctxMenu = null;
            }}
          >
            以此为中心
          </button>
          <button
            class="ctxitem"
            onclick={() => {
              const next = { lat: point.lat, lon: point.lon };
              ruler = ruler.length === 1 ? [...ruler, next] : [next];
              ctxMenu = null;
            }}
          >
            {ruler.length === 1 ? '测距到此处' : '从此处测距'}
          </button>
          {#if edit && !editor && snap.available}
            {#if point.index > 0 && [16, 82].includes(snap.items[point.index - 1]?.command ?? 0)}
              <button
                class="ctxitem"
                onclick={() => {
                  const src = missionState.local[point.index - 1];
                  if (src) copiedPoint = { ...src };
                  ctxMenu = null;
                }}
              >
                复制航点 #{point.index}
              </button>
            {/if}
            {#if copiedPoint && point.index <= 0}
              <button
                class="ctxitem"
                onclick={() => {
                  if (copiedPoint && pasteWaypoint(copiedPoint, point.lat, point.lon, selected)) {
                    draftKey = '';
                    map?.setSelected(missionState.selected);
                    refresh();
                  }
                  ctxMenu = null;
                }}
              >
                粘贴航点 #{copiedPoint.seq} · {selected ? '插到 #' + selected + ' 后' : '追加到末尾'}
              </button>
            {/if}
          {/if}
          {#if edit && !editor && profile}
            <button
              class="ctxitem"
              onclick={() => {
                routeOpen = true;
                speedMode = false;
                boxing = true;
                lastSeq = snap.localCount;
                ctxMenu = null;
              }}
            >
              框选航点改高
            </button>
            {#if point.index > 0 && snap.items.some((it) => it.seq === point.index && isRelativeWaypoint(it))}
              <button
                class="ctxitem"
                onclick={() => {
                  routeOpen = true;
                  speedMode = false;
                  lastSeq = snap.localCount;
                  picked = picked.includes(point.index)
                    ? picked.filter((n) => n !== point.index)
                    : [...picked, point.index];
                  ctxMenu = null;
                }}
              >
                {picked.includes(point.index) ? '移出多选' : '加入多选'} #{point.index}
              </button>
            {/if}
          {/if}
          {#if editor && point.index >= 0 && editor.radius == null}
            <button
              class="ctxitem danger"
              disabled={editor.busy}
              onclick={() => {
                editor?.remove(point.index);
                ctxMenu = null;
              }}
            >
              {editor.kind !== 'rally' ? '删除顶点 #' + (point.index + 1) : '删除集结点 R' + point.index}
            </button>
          {:else if !editor && edit && point.index > 0}
            <button
              class="ctxitem danger"
              onclick={() => {
                map?.onDeleteWaypoint?.(point.index);
                ctxMenu = null;
              }}
            >
              删除航点 #{point.index}
            </button>
          {:else if !isPx4Now() && editor?.radius == null}
            {#if planning.fence && (!editor || editor.kind === 'fence')}
              <button class="ctxitem" disabled={planning.fence.busy} onclick={() => addPlanPoint('fence')}>
                添加围栏顶点
              </button>
            {/if}
            {#if planning.rally && (!editor || editor.kind === 'rally')}
              <button class="ctxitem" disabled={planning.rally.busy} onclick={() => addPlanPoint('rally')}>
                添加集结点
              </button>
            {/if}
          {/if}
          {#if !isPx4Now()}
            <button
              class="ctxitem"
              onclick={() => {
                layersOpen = true;
                ctxMenu = null;
              }}
            >
              图层管理
            </button>
          {/if}
          {#if !editor}
            {#if edit}
              <button
                class="ctxitem"
                onclick={() => {
                  addWaypoint(point.lat, point.lon, missionState.selected);
                  refresh();
                  ctxMenu = null;
                }}
              >
                在此加航点
              </button>
            {/if}
            <button
              class="ctxitem"
              onclick={() => {
                noteMapPicked(point.lat, point.lon);
                ctxMenu = null;
              }}
            >
              设为 RTK 上报点
            </button>
            <details>
              <summary>飞行指令</summary>
              <div class="ctxalt">
                <span>高度</span>
                <input type="number" min="1" max="500" bind:value={gotoAlt} />
                <span class="unit">m</span>
              </div>
              <button class="ctxitem primary" onclick={flyToHere}>✈ 飞到此处</button>
            </details>
          {/if}
          <button class="ctxitem" onclick={() => (ctxMenu = null)}>取消</button>
          {#if gotoNote !== ''}<div class="ctxnote">{gotoNote}</div>{/if}
        </div>
      {/if}

      <!-- 航点参数卡片：点地图上的航点就浮出来，不用去顶部工具栏找。
         放地图上是因为'改的是地图上的那个点'，位置本身就是上下文。 -->
      {#if selectedItem !== null && edit}
        <div class="wpcard">
          <div class="wc-h">
            <b>{selectedItem.command === ROI_COMMAND ? '◎ ROI' : '航点'} #{selectedItem.seq}</b>
            <span>MAV_CMD {selectedItem.command}</span>
            <span class="grow"></span>
            <button
              class="wc-x"
              title="关闭"
              onclick={() => {
                missionState.selected = 0;
                refresh();
              }}
            >
              ×
            </button>
          </div>
          <!-- 仅展示当前动作使用的字段。 -->
          {#if coordHint(selectedItem.command) !== ''}
            <div class="wc-hint">{coordHint(selectedItem.command)}</div>
          {/if}
          {#if coordUse.lat}
            <label class="wc-row">
              <span>纬度</span>
              <input
                type="text"
                inputmode="decimal"
                value={latDraft}
                oninput={(e) => (latDraft = (e.currentTarget as HTMLInputElement).value)}
                onkeydown={(e) => {
                  if (e.key === 'Enter') applyCoord();
                }}
              />
            </label>
            <label class="wc-row">
              <span>经度</span>
              <input
                type="text"
                inputmode="decimal"
                value={lonDraft}
                oninput={(e) => (lonDraft = (e.currentTarget as HTMLInputElement).value)}
                onkeydown={(e) => {
                  if (e.key === 'Enter') applyCoord();
                }}
              />
            </label>
          {/if}
          {#if coordUse.alt}
            <label class="wc-row">
              <span>高度</span>
              <input
                type="text"
                inputmode="decimal"
                value={altDraft}
                oninput={(e) => (altDraft = (e.currentTarget as HTMLInputElement).value)}
                onkeydown={(e) => {
                  if (e.key === 'Enter') applyAlt();
                }}
              />
              <i>m</i>
            </label>
          {/if}
          <!--
            动作下拉：按 ACTION_GROUPS 分 optgroup。
            一次平铺列出 16 个命令用户会挑花眼，分成 飞行/流程/载荷/速度 四类更好找；
            切换动作会**清空 param1..4**（见 changeCommand 的注释）。
          -->
          <label class="wc-row">
            <span>动作</span>
            <select
              title="动作类型（决定下面 param1..4 的含义）"
              onchange={(e) => changeCommand(Number((e.currentTarget as HTMLSelectElement).value))}
            >
              {#each actionGroups as g (g.label)}
                <optgroup label={g.label}>
                  {#each g.commands as c (c)}
                    <option value={c} selected={selectedItem.command === c}>
                      {CMD_NAMES[c] ?? '命令 ' + c}
                    </option>
                  {/each}
                </optgroup>
              {/each}
            </select>
          </label>
          <label class="wc-row">
            <span>坐标系</span>
            <select
              title="高度基准：相对高度 = 相对 home；绝对高度 = 海拔"
              onchange={(e) => {
                patchWaypoint(selectedItem.seq, { frame: Number((e.currentTarget as HTMLSelectElement).value) });
                refresh();
              }}
            >
              {#if FRAME_NAMES[selectedItem.frame] === undefined}
                <option value={selectedItem.frame} selected>Frame {selectedItem.frame}</option>
              {/if}
              {#each Object.entries(FRAME_NAMES) as [k, v] (k)}
                <option value={k} selected={selectedItem.frame === Number(k)}>{v} ({k})</option>
              {/each}
            </select>
          </label>

          <!--
            param1..4：含义**随动作变化**，标签从 PARAM_LABELS 取；不适用的位灰掉。
            越界时只高亮不发红报错弹窗——用户正在输，还没打完不该被弹窗打断；
            原因写在下面的 .wc-err 里，同时禁用「应用参数」。
          -->
          {#if !hasParams}
            <div class="wc-hint">此动作没有可编辑的 P1–P4 字段。</div>
          {/if}
          {#if selectedItem.command === 178}
            <div class="wc-hint">P1 速度类型 · 0 空速 / 1 地速 / 2 爬升 / 3 下降。P2、P3 用 -1 保持，-2 恢复默认。</div>
          {/if}
          {#each paramLabels(selectedItem.command) as label, i (i)}
            {#if label}
              <label class="wc-row" class:bad={(paramErrors[i] ?? '') !== ''}>
                <span title={ruleTitle(selectedItem.command, i)}>P{i + 1}</span>
                <input
                  type="text"
                  inputmode="decimal"
                  title={ruleTitle(selectedItem.command, i)}
                  value={paramDraft[i]}
                  oninput={(e) => (paramDraft[i] = (e.currentTarget as HTMLInputElement).value)}
                  onkeydown={(e) => {
                    if (e.key === 'Enter') applyParams();
                  }}
                />
                <i class="param-label" title={ruleTitle(selectedItem.command, i)}>{label}</i>
              </label>
            {/if}
          {/each}
          {#if !paramOk}
            <div class="wc-err">{paramReason}</div>
          {/if}

          <label class="wc-row">
            <span>继续</span>
            <input
              type="checkbox"
              checked={selectedItem.autocontinue}
              onchange={(e) => {
                patchWaypoint(selectedItem.seq, { autocontinue: (e.currentTarget as HTMLInputElement).checked });
                refresh();
              }}
            />
            <i>关 = 到点停住等指令</i>
          </label>

          <div class="wc-f">
            <!-- 回车和这个按钮走同一条校验；越界时禁用，title 给出原因 -->
            {#if hasParams}
              <button
                class="wc-apply"
                disabled={!paramOk}
                title={paramOk ? '把 param1..4 写进这条航点（输入框里按回车等价）' : '参数越界：' + paramReason}
                onclick={applyParams}
              >
                应用参数
              </button>
            {/if}
            <span class="grow"></span>
            <button
              class="wc-del"
              onclick={() => {
                map?.onDeleteWaypoint?.(selectedItem.seq);
              }}
            >
              删除
            </button>
          </div>
        </div>
      {/if}
    </div>
  </div>

  {#if routeOpen && !editor && snap.localCount}
    <TerrainProfile
      items={snap.items}
      homeAlt={snap.hasHome ? missionState.remoteHome?.alt : undefined}
      mark={(point) => map?.setProfilePoint(point)}
      markLeg={(points) => map?.setProfileLeg(points)}
    />
  {/if}

  {#if confirmOpen}
    <div class="modal">
      <div class="box">
        <h4>确认上传任务 · {diff.total} 条</h4>
        <p class="danger">将整体替换飞控任务。飞行中请勿上传。</p>
        <p>按序号对比 · 新增 {diff.added} · 删除 {diff.removed} · 修改 {diff.changes.length}</p>
        {#if diff.same}
          <p>与上次下载的任务一致。</p>
        {:else}
          <div class="changes">
            {#each diff.changes as change (change.seq)}
              {#each change.fields as key (key)}
                <div>
                  <b>#{change.seq}</b>
                  <span>{fieldNames[key]}</span>
                  <s>{diffValue(key, change.before[key])}</s>
                  <strong>→ {diffValue(key, change.after[key])}</strong>
                </div>
              {/each}
            {/each}
            {#each missionState.local.slice(missionState.remote.length) as it (it.seq)}
              <div>
                <b>#{it.seq}</b><strong>新增</strong><span>{diffValue('command', it.command)}</span>
                <strong>{coordsUsed(it.command).alt ? it.alt + ' m' : '—'}</strong>
              </div>
            {/each}
            {#each missionState.remote.slice(missionState.local.length) as it (it.seq)}
              <div><b>#{it.seq}</b><span class="danger">删除</span><s>{diffValue('command', it.command)}</s></div>
            {/each}
          </div>
        {/if}
        <p class="dim">上传完成后自动重新下载核对。</p>
        <div class="row">
          <button class="tb warn" onclick={doUpload}>确认上传</button>
          <button class="tb" onclick={() => (confirmOpen = false)}>取消</button>
        </div>
      </div>
    </div>
  {/if}
</div>

<style>
  .crossings {
    color: #ffba67;
    overflow-wrap: anywhere;
  }
  .box-tool {
    position: absolute;
    inset: 0;
    z-index: 12;
    touch-action: none;
    cursor: crosshair;
  }
  .box-tool div {
    position: absolute;
    border: 1px solid #53e8ba;
    background: #28dba130;
    pointer-events: none;
  }
  /* 主体：宽面板是「左列表 + 右地图」 */
  .mp .bar .tb,
  .mp .bar .tbb {
    white-space: nowrap;
  }
  .plan-help,
  .plan-tip {
    font-size: 12px;
    line-height: 1.5;
  }
  .plan-help {
    color: #a8c0d3;
  }
  .plan-tip {
    color: #ffcf79;
    font-weight: 600;
  }
  .body {
    flex: 1;
    min-height: 0;
    display: flex;
  }
  .wplist.hide-list {
    display: none;
  }
  .wplist {
    flex: 0 0 15rem;
    width: 15rem;
    min-width: 0;
    display: flex;
    flex-direction: column;
    border-right: 1px solid #1b2733;
    background: #0b131a;
    min-height: 0;
  }

  /*
    窄面板改成「上列表 + 下地图」。
    判据用**面板宽度**（container query）而不是视口：同一块屏上用户可能把地图
    拖成半宽，那时也该切竖排。15rem 的侧栏 + 剩下的地图在 390 px 宽下
    地图只剩一条缝，航点坐标还折行，两边都不能用。
  */
  @container (max-width: 860px) {
    .body {
      flex-direction: column;
    }
    .wplist {
      flex: 0 0 auto;
      width: auto;
      max-height: 34%;
      border-right: none;
      border-bottom: 1px solid #1b2733;
    }
  }
  .wl-h {
    display: flex;
    align-items: center;
    gap: 6px;
    padding: 5px 8px;
    font-size: 11px;
    color: #8aa4bb;
    border-bottom: 1px solid #1b2733;
  }
  .wl-h .tb {
    padding-inline: 6px;
    font-size: 12px;
  }
  .wl-n {
    color: #4aa3ff;
    font-family: ui-monospace, monospace;
  }
  .route-preview {
    padding: 8px;
    color: #a9bfd2;
    font-size: 11px;
    overflow-y: auto;
    max-height: 48%;
    border-bottom: 1px solid #263948;
  }
  .route-preview > span,
  .route-preview > b {
    display: block;
    margin-top: 4px;
  }
  .route-preview svg {
    display: block;
    width: 100%;
    max-height: 68px;
  }
  .range {
    display: flex;
    gap: 5px;
    padding: 4px;
    align-items: center;
  }
  .range input {
    width: 0;
    min-width: 0;
    flex: 1;
    background: #0c1925;
    color: #d6e9fa;
    border: 1px solid #31516c;
    border-radius: 5px;
  }
  @media (max-height: 700px) {
    .mp.edit .wplist {
      overflow-y: auto;
    }
    .mp.edit .wplist > * {
      flex: none;
    }
    .mp.edit .wplist .wl-scroll {
      overflow: visible;
    }
    .mp.edit .route-preview {
      max-height: none;
    }
  }
  .wl-row:has(input[type='checkbox']) {
    padding-left: 28px;
    position: relative;
  }
  .wl-row input[type='checkbox'] {
    position: absolute;
    left: 3px;
    top: 3px;
    margin: 0;
  }
  .wl-row:has(input:checked) {
    background: #12382f;
  }
  .wl-row[draggable='true'] {
    cursor: grab;
  }
  .wl-scroll {
    flex: 1;
    overflow-y: auto;
    overflow-x: hidden;
  }
  .wl-row {
    display: grid;
    grid-template-columns: 1.6rem 1fr 3rem;
    grid-template-rows: auto auto;
    gap: 0 6px;
    padding: 4px 8px;
    font-size: 11px;
    color: #cfe3f5;
    cursor: pointer;
    border-left: 2px solid transparent;
  }
  .wl-row:hover {
    background: #121c26;
  }
  .wl-row.sel {
    background: #16283a;
    border-left-color: #4aa3ff;
  }
  /* ROI 是兴趣点不是航点：洋红标识与地图靶环对应 */
  .wl-row.roi .wl-seq,
  .wl-row.roi .wl-cmd {
    color: #f0abfc;
  }
  .dimmed {
    color: #3d4f5e;
    font-style: italic;
  }
  .wl-seq {
    grid-row: span 2;
    color: #4aa3ff;
    font-family: ui-monospace, monospace;
    align-self: center;
  }
  .wl-cmd {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .wl-alt {
    color: #ffb020;
    font-family: ui-monospace, monospace;
    text-align: right;
  }
  .wl-ll {
    grid-column: 2 / span 2;
    color: #6c8399;
    font-family: ui-monospace, monospace;
    font-size: 11px;
    line-height: 1.25;
  }
  .wl-empty {
    padding: 12px 10px;
    font-size: 11px;
    color: #5d7486;
    line-height: 1.6;
  }
  .wl-stats {
    border-top: 1px solid #1b2733;
    padding: 5px 8px 7px;
    background: #0d1720;
  }
  .wst-h {
    display: flex;
    align-items: center;
    font-size: 11px;
    color: #8aa4bb;
    margin-bottom: 3px;
  }
  .wst-r {
    background: none;
    border: none;
    color: #6c8399;
    cursor: pointer;
    font-size: 13px;
    padding: 0 4px;
  }
  .wst-r:hover {
    color: #4aa3ff;
  }
  .wst-grid {
    display: grid;
    grid-template-columns: auto 1fr;
    gap: 1px 8px;
    font-size: 11px;
  }
  .wst-k {
    color: #6c8399;
  }
  .wst-v {
    color: #cfe3f5;
    font-family: ui-monospace, monospace;
    text-align: right;
  }
  .wst-note {
    margin-top: 4px;
    font-size: 10px;
    color: #5d7486;
    line-height: 1.4;
  }
  .wl-home {
    display: grid;
    grid-template-columns: 1.6rem 1fr;
    gap: 6px;
    padding: 4px 8px;
    border-top: 1px solid #1b2733;
    font-size: 11px;
  }
  .wl-seq.h {
    color: #ffb020;
    font-family: ui-monospace, monospace;
  }

  .mp {
    position: relative;
    display: flex;
    flex-direction: column;
    height: 100%;
    min-height: 0;
    /* 兜底：任何子元素都不许把面板撑得比容器宽。溢出会把 canvas 一起撑宽，
       而 canvas 撑宽后地图内容就不再和容器对齐 —— 这是"看起来只画了一半"的根源。 */
    overflow: hidden;
    /* 让下面的 @container 以面板自身宽度为判据，而不是视口宽度 */
    container-type: inline-size;
  }
  .bar {
    display: flex;
    align-items: center;
    gap: 5px;
    /* 窄屏必须允许换行：这一排有「图源下拉 + 瓦片数 + 跟随 + 回中 + 拖拽提示」，
       不换行时整条 bar 会把面板撑到 478px（390px 窗口里横向溢出 88px），
       而面板溢出后 canvas 跟着变宽 —— 看起来就像"地图只画了一部分"。 */
    flex-wrap: wrap;
    row-gap: 4px;
    padding: 3px 5px;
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
  .tb.on {
    color: #06090d;
    background: #35d07f;
    border-color: #35d07f;
  }
  /* ROI 工具激活：洋红底 + 加粗，和地图上的 ROI 靶环/提示条同色 */
  .tb.roi.on {
    color: #240a2e;
    background: #f0abfc;
    border-color: #f0abfc;
    font-weight: 700;
  }
  .roitool {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 6px 10px;
    padding: 6px 10px;
    background: #2a1436;
    border-bottom: 1px solid #a044c2;
    color: #f5d0fe;
    font-size: 12px;
    flex: 0 0 auto;
  }
  .roitool .roi-ic {
    color: #f0abfc;
    font-size: 16px;
    line-height: 1;
  }
  .roitool b {
    color: #f0abfc;
  }
  .roi-msg {
    color: #f5d0fe;
  }
  .roi-alt {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    color: #e9c8f5;
  }
  .roi-alt input {
    width: 5.5rem;
    font: inherit;
    font-size: 11px;
    color: #fdf4ff;
    background: #160a1e;
    border: 1px solid #7e3a96;
    border-radius: 3px;
    padding: 1px 4px;
  }
  .roitool .roi-alt i {
    color: #cfa6dd;
    font-style: normal;
    font-size: 11px;
  }
  .roi-cancel {
    color: #f5d0fe;
    background: #3b1a4a;
    border-color: #a044c2;
  }
  .roi-cancel kbd {
    font: inherit;
    font-size: 10px;
    opacity: 0.75;
    border: 1px solid currentColor;
    border-radius: 2px;
    padding: 0 2px;
  }
  .roi-note {
    flex: 1 0 100%;
    color: #fbd6ff;
    font-family: ui-monospace, monospace;
    font-size: 11px;
  }
  /* 瓦片缓存计数：只读信息，视觉上比按钮弱一档 */
  .tb.cache {
    color: #7fb6d9;
    border-style: dashed;
  }
  /* 面板打开时按钮保持高亮，提示「当前在管的就是它」 */
  .tb.cache.armed {
    color: #ffb4b4;
    background: #2a1519;
    border: 1px solid #7a2f38;
  }
  .clearpop {
    position: absolute;
    top: 30px;
    left: 8px;
    z-index: 40;
    width: 22rem;
    padding: 10px;
    display: flex;
    flex-direction: column;
    gap: 8px;
    background: #140f12;
    border: 1px solid #4a2128;
    border-radius: 5px;
    box-shadow: 0 8px 24px #000a;
  }
  .filein {
    display: none;
  }
  .filemenu {
    width: 22rem;
  }
  .filemenu .xf-row .tbb {
    flex: 1;
  }
  /* 模板弹层：模板条目要带一句说明，纵向排开，选中项高亮 */
  .xform.tplmenu {
    width: min(29rem, calc(100% - 24px));
    max-height: calc(100% - 44px);
    overflow: auto;
  }
  .tplmenu > * {
    flex-shrink: 0;
  }
  .tplmenu .xf-row .tbb {
    flex: 0 0 auto;
  }
  .tpl-list {
    display: grid;
    grid-template-columns: repeat(2, minmax(0, 1fr));
    gap: 3px;
    max-height: 11rem;
    overflow-y: auto;
  }
  .tpl-item {
    display: flex;
    flex-direction: column;
    align-items: flex-start;
    gap: 1px;
    font: inherit;
    font-size: 11px;
    text-align: left;
    color: #9ab8d4;
    background: #0b131a;
    border: 1px solid #1b2a36;
    border-radius: 3px;
    padding: 4px 7px;
    cursor: pointer;
  }
  .tpl-item b {
    font-weight: 600;
    color: #cfe3f5;
  }
  .tpl-item.on {
    background: #1b3550;
    border-color: #2f5a86;
  }
  .tbb.on {
    background: #1b3550;
    color: #cfe3f5;
    border-color: #2f5a86;
  }
  .tbb:disabled {
    color: #5d7486;
    cursor: not-allowed;
  }
  .xform {
    position: absolute;
    top: 30px;
    left: 8px;
    z-index: 40;
    width: 21rem;
    padding: 9px 10px 10px;
    display: flex;
    flex-direction: column;
    gap: 6px;
    background: #101a24;
    border: 1px solid #2c4358;
    border-radius: 5px;
    box-shadow: 0 8px 24px #000a;
    font-size: 11px;
  }
  .xf-h {
    display: flex;
    align-items: center;
    color: #cfe3f5;
  }
  .xf-tip {
    color: #7f98ad;
    line-height: 1.5;
  }
  .xf-tip.dim {
    color: #5d7486;
    border-top: 1px solid #1b2733;
    padding-top: 5px;
  }
  .xf-row {
    display: flex;
    align-items: center;
    gap: 6px;
  }
  .xf-row > span:first-child {
    flex: 0 0 2.4rem;
    color: #8aa4bb;
  }
  .xf-row label {
    display: flex;
    align-items: center;
    gap: 3px;
    color: #7f98ad;
  }
  .xf-row input {
    width: 4.2rem;
    background: #0b131a;
    color: #cfe3f5;
    border: 1px solid #2c4358;
    border-radius: 3px;
    padding: 2px 4px;
    font-size: 11px;
  }
  .xf-row select {
    background: #0b131a;
    color: #cfe3f5;
    border: 1px solid #2c4358;
    border-radius: 3px;
    padding: 2px 4px;
    font-size: 11px;
  }
  .xf-row i {
    font-style: normal;
    color: #5d7486;
  }
  .xf-note {
    color: #ffb020;
    line-height: 1.4;
  }
  .cptitle {
    font-size: 12px;
    color: #ffc9c9;
  }
  .cpwarn {
    font-size: 11px;
    line-height: 1.6;
    color: #b8a3a6;
  }
  .cpwarn b {
    color: #ff9b9b;
  }
  .cprow {
    display: grid;
    grid-template-columns: auto 1fr;
    gap: 8px;
    align-items: center;
    font-size: 11px;
    color: #9ab8d4;
  }
  .cprow code {
    color: #ffc9c9;
    background: #2a1519;
    padding: 0 4px;
    border-radius: 2px;
  }
  .cpin {
    padding: 4px 6px;
    font: inherit;
    font-size: 11px;
    color: #ffe4e4;
    background: #0d0a0c;
    border: 1px solid #4a2128;
    border-radius: 3px;
  }
  .cpbtns {
    display: flex;
    justify-content: flex-end;
    gap: 6px;
  }
  .tbb {
    font: inherit;
    font-size: 11px;
    color: #8ea4b5;
    background: #0a1219;
    border: 1px solid #1b2a36;
    border-radius: 3px;
    padding: 3px 10px;
    cursor: pointer;
  }
  .tbb.danger {
    color: #ffc9c9;
    border-color: #7a2f38;
    background: #2a1519;
  }
  .tbb.danger:disabled {
    color: #5a4a4c;
    border-color: #2a2022;
    background: #14100f;
    cursor: not-allowed;
  }
  /* 数据源分段控件：三个按钮连成一条，选中项高亮（比下拉少一次点击） */
  .seg {
    display: inline-flex;
    align-items: center;
    gap: 2px;
    border: 1px solid #1b2a36;
    border-radius: 4px;
    padding: 1px;
  }
  .seg .tbb {
    border: none;
    background: transparent;
    padding: 1px 7px;
    border-radius: 3px;
  }
  .seg .tbb.on {
    background: #1b3550;
    color: #cfe3f5;
  }
  .seg .dots {
    color: #5d7486;
    font-size: 11px;
    padding: 0 6px 0 2px;
  }
  .cnote {
    font-size: 11px;
    color: #8ee9b0;
  }
  /* 地图源下拉：宽度随内容，别让它挤掉按钮 */
  .src {
    max-width: 15rem;
    padding: 2px 4px;
    background: #111a24;
    color: #cfe3f5;
    border: 1px solid #24303d;
    border-radius: 3px;
    font-size: 11px;
  }

  .tb.warn {
    color: #ffb020;
    border-color: #4a3a12;
  }
  .tb:disabled {
    opacity: 0.35;
    cursor: not-allowed;
  }
  .grow {
    flex: 1 1 auto;
  }
  .cnt {
    font-size: 11px;
    color: #5d7486;
    white-space: nowrap;
  }
  .cnt b {
    color: #c9d7e2;
  }
  .cnt .home {
    color: #ffb020;
    border: 1px solid #4a3a12;
    border-radius: 3px;
    padding: 0 4px;
    margin-left: 5px;
  }
  .dirty {
    color: #ffb020;
    margin-left: 6px;
  }
  .note {
    padding: 2px 6px;
    font-size: 11px;
    color: #5d7486;
    background: #0a1219;
    border-bottom: 1px solid #101a24;
  }
  .note.run {
    color: #ffb020;
  }
  .note.err {
    color: #ff6b6b;
  }
  .hover {
    position: absolute;
    left: 8px;
    top: 30px;
    font-size: 11px;
    color: #4aa3ff;
    background: rgba(6, 9, 13, 0.8);
    padding: 1px 5px;
    border-radius: 3px;
    pointer-events: none;
    z-index: 3;
  }
  /*
   * 航点参数卡片：浮在地图右下角。
   *
   * 三处别动：
   *   - `bottom: 84px`：右下角有 ⚙ / AI 两个 fixed 浮钮（right 10-74px、bottom 10-18px），
   *     贴底放会把「应用参数 / 继续」压在浮钮底下点不到（用户报的就是这个）；
   *   - `z-index: 4`：要盖过右上角的 HUD 画中画（z-index 3）。HUD 是只读的，
   *     卡片是正在操作的东西，重叠时该卡片在上；
   *   - `max-height + overflow`：面板矮的时候卡片不能长到天上去。
   */
  .wpcard {
    position: absolute;
    right: 8px;
    bottom: 84px;
    z-index: 4;
    max-height: calc(100% - 96px);
    overflow-y: auto;
    width: min(20rem, calc(100% - 24px));
    padding: 6px 8px;
    background: rgba(10, 18, 26, 0.94);
    border: 1px solid #2b3d4f;
    border-radius: 5px;
    box-shadow: 0 6px 20px #0008;
    font-size: 11px;
    display: flex;
    flex-direction: column;
    gap: 3px;
  }
  .wc-h {
    display: flex;
    align-items: center;
    gap: 4px;
    color: #4aa3ff;
    padding-bottom: 2px;
  }
  .wc-x {
    background: none;
    border: none;
    color: #6c8399;
    font-size: 14px;
    line-height: 1;
    cursor: pointer;
    padding: 0 2px;
  }
  .wc-x:hover {
    color: #ff6b6b;
  }
  .wc-row {
    display: flex;
    align-items: center;
    gap: 6px;
  }
  .wc-row > span {
    width: 2.2rem;
    color: #8aa4bb;
  }
  .wc-row > input {
    flex: 1;
    min-width: 0;
    padding: 2px 4px;
    background: #0a1218;
    color: #cfe3f5;
    border: 1px solid #24303d;
    border-radius: 3px;
    font-family: ui-monospace, SFMono-Regular, Menlo, monospace;
    font-size: 11px;
  }
  .wc-row > select {
    flex: 1;
    min-width: 0;
    padding: 2px 4px;
    background: #0a1218;
    color: #cfe3f5;
    border: 1px solid #24303d;
    border-radius: 3px;
    font-size: 11px;
  }
  .wc-row > i {
    color: #6c8399;
    font-style: normal;
  }
  .wc-row > i.param-label {
    flex: 0 0 48%;
    color: #a7bfd4;
  }
  .wc-hint {
    font-size: 11px;
    color: #d9a441;
    background: #2a2113;
    border: 1px solid #4a3a1d;
    border-radius: 3px;
    padding: 3px 5px;
    line-height: 1.35;
  }
  .wc-row.bad > input {
    border-color: #7a2a2a;
    color: #ff9d9d;
  }
  .wc-row.bad > span {
    color: #ff9d9d;
  }
  /* 错误原因条：和 .wc-hint 同尺寸，但走红色系，避免和「不参与导航」那条混在一起 */
  .wc-err {
    font-size: 11px;
    color: #ff9d9d;
    background: #2a1414;
    border: 1px solid #4a2020;
    border-radius: 3px;
    padding: 3px 5px;
    line-height: 1.35;
  }
  .wc-apply {
    padding: 2px 8px;
    background: #12202c;
    color: #79c0ff;
    border: 1px solid #24303d;
    border-radius: 3px;
    font-size: 11px;
    cursor: pointer;
  }
  .wc-apply:hover:not(:disabled) {
    background: #1e2f3f;
  }
  .wc-apply:disabled {
    opacity: 0.35;
    cursor: not-allowed;
  }

  .wc-f {
    display: flex;
    align-items: center;
    gap: 4px;
    padding-top: 2px;
  }
  .wc-del {
    padding: 2px 8px;
    background: #3a1d1d;
    color: #ffb0b0;
    border: 1px solid #5a2a2a;
    border-radius: 3px;
    font-size: 11px;
    cursor: pointer;
  }
  .wc-del:hover {
    background: #4a2424;
  }

  .layerbar,
  .layerbar label {
    display: flex;
    align-items: center;
    gap: 5px;
  }
  .layerbar {
    flex-wrap: wrap;
    padding: 4px 8px;
    background: #101d29;
    font-size: 12px;
    color: #c9d7e2;
  }
  .ruler {
    position: absolute;
    bottom: 32px;
    left: 10px;
    background: #112739;
    border: 1px solid #4d94af;
    border-radius: 6px;
    color: white;
    z-index: 4;
  }
  .ctxmenu summary {
    cursor: pointer;
    color: #ffcc83;
    border-top: 1px solid #293d4f;
    padding: 8px;
    font-size: 12px;
  }
  .ctxitem.danger {
    color: #ff938b;
  }
  .ctxmenu {
    max-height: calc(100% - 6px);
    overflow: auto;
    overscroll-behavior: contain;
    /*
     * **absolute，相对 `.cw`**（canvas 的父容器，canvas 在它里面铺满）。
     *
     * 坐标由 map.ts 传来，是相对 canvas 的布局 CSS px —— 两边同一坐标系。
     * 不要改 `fixed` + clientX：WebView2 的 ZoomFactor 会把 fixed 的 left/top 再缩放一次
     * （125% 时菜单位置 = 点击点 × 1.25，实测偏了 294 px），
     * 表现就是「右键点 A、菜单弹在 B」，而且点「飞到这里」飞的是 A —— 以为飞错了地方。
     */
    position: absolute;
    z-index: 20;
    background: #0b131a;
    border: 1px solid #24303d;
    border-radius: 4px;
    box-shadow: 0 6px 20px rgba(0, 0, 0, 0.55);
    padding: 5px;
    font-size: 11px;
    /* 菜单不要超出地图右/下边缘 */
    max-width: min(240px, calc(100% - 6px));
    min-width: min(204px, calc(100% - 6px));
  }
  .ctxcoord {
    user-select: text;
    cursor: text;
    font-family: ui-monospace, monospace;
    font-size: 11px;
    color: #5d7486;
    padding: 2px 4px 4px;
    border-bottom: 1px solid #16222d;
    margin-bottom: 4px;
  }
  .ctxalt {
    display: flex;
    align-items: center;
    gap: 4px;
    padding: 2px 4px 5px;
    color: #8aa4bb;
  }
  .ctxalt input {
    width: 4.2rem;
    background: #0a1218;
    color: #cfe3f5;
    border: 1px solid #24303d;
    border-radius: 3px;
    font-size: 11px;
    padding: 1px 4px;
  }
  .ctxalt .unit {
    font-size: 11px;
    color: #5d7486;
  }
  .ctxitem {
    display: block;
    width: 100%;
    text-align: left;
    background: none;
    border: none;
    color: #c9d7e2;
    font-size: 11px;
    padding: 4px 6px;
    border-radius: 3px;
    cursor: pointer;
  }
  .ctxitem:hover:not(:disabled) {
    background: #16222e;
  }
  .ctxitem:disabled {
    opacity: 0.4;
    cursor: not-allowed;
  }
  .ctxitem.primary {
    color: #79c0ff;
    font-weight: 600;
  }
  .ctxnote {
    font-size: 11px;
    color: #ffb020;
    padding: 4px 6px 2px;
    line-height: 1.5;
    border-top: 1px solid #16222d;
    margin-top: 3px;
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
  }
  /* 地图飞行 HUD：横向自适应，空间分给航向、姿态、速度/高度和双行状态读数。 */
  .hud-pip {
    position: absolute;
    right: 8px;
    top: 8px;
    width: 190px;
    height: 110px;
    max-width: calc(100% - 16px);
    max-height: calc(100% - 16px);
    border-radius: 12px;
    overflow: hidden;
    border: 1px solid #3a647d;
    background: #09111a;
    box-shadow:
      0 8px 24px #0009,
      inset 0 1px 0 #ffffff12;
    backdrop-filter: blur(8px);
    pointer-events: none;
    z-index: 3;
  }
  .hud-pip canvas {
    width: 100%;
    height: 100%;
  }
  .modal {
    position: absolute;
    inset: 0;
    background: rgba(4, 7, 10, 0.72);
    display: flex;
    align-items: center;
    justify-content: center;
    z-index: 10;
  }
  .note.file-result {
    display: flex;
    align-items: center;
    justify-content: space-between;
    white-space: normal;
    gap: 8px;
  }
  .changes {
    max-height: min(32vh, 300px);
    overflow: auto;
    font-variant-numeric: tabular-nums;
  }
  .changes > div {
    display: grid;
    grid-template-columns: 3rem 1fr 1.3fr 1.5fr;
    gap: 6px;
    padding: 5px;
    border-top: 1px solid #213647;
    overflow-wrap: anywhere;
  }
  .changes strong {
    color: #69debd;
  }
  .changes s {
    color: #9cb4c7;
  }
  .box {
    width: min(540px, 90%);
    max-height: 90%;
    overflow: auto;
    background: #0d1822;
    border: 1px solid #4a3a12;
    border-radius: 6px;
    padding: 12px 14px;
    font-size: 11px;
    color: #c9d7e2;
    line-height: 1.6;
  }
  .box h4 {
    margin: 0 0 6px;
    color: #ffb020;
    font-size: 12px;
  }
  .box p {
    margin: 4px 0;
  }
  .danger {
    color: #ff9d9d;
  }
  .dim {
    color: #5d7486;
    font-size: 11px;
  }
  .row {
    display: flex;
    gap: 8px;
    margin-top: 10px;
  }
  /* ---- 窄屏（手机横屏）----
     986 px 宽里，航点列表占掉 40% 之后地图只剩一条缝；
     非编辑态把列表收起，编辑时再让它出来（编辑本来就要列表和图并排）。 */
  @media (max-width: 1100px), (max-height: 700px) {
    .mp:not(.edit) .wplist {
      display: none;
    }
    .mp .bar {
      gap: 4px;
      padding: 3px 5px;
    }
    .mp .tb {
      padding: 2px 6px;
      font-size: 11px;
    }
  }
</style>
