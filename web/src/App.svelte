<script lang="ts">
  /**
   * 工作台外壳（docs/STUDIO.md §4）。
   *
   * 三层责任分得很清：
   *   1. 数据源（ws）—— 只往 state/telemetry 的 Float32Array 里写；
   *   2. 布局（本文件 + studio/）—— 只在用户操作时变，低频；
   *   3. 面板（studio/panels/）—— 高频面板自己在 rAF 里读数组，不经过 Svelte。
   * 这三层之间没有"数据流"，只有两个共享点：telemetry 的缓冲区、控制帧回调。
   */
  import { onMount } from 'svelte';
  import { downloadBlob } from './lib/fileDownload';
  import { setPlanning } from './studio/planning';
  import Layout from './studio/Layout.svelte';
  import AiDock from './studio/AiDock.svelte';
  import SettingsDock from './studio/SettingsDock.svelte';
  import type { PanelActions } from './studio/PanelFrame.svelte';
  import type { LayoutDoc, LayoutNode } from './studio/types';
  import { changePanelType, removePanel, splitPanel, validateLayout, walkPanels } from './studio/layout';
  import { PRESETS, PRESET_GROUPS, dropHudWhenMapPresent, presetById, presetsInGroup } from './studio/presets';
  import { getPanel } from './studio/registry';
  import { EDITION_ENGLISH, EDITION_NAME, isDomainEnabled } from './studio/edition';
  import {
    clearPresetLayout,
    clearStorage,
    loadCurrentPresetId,
    loadFromStorage,
    loadFromUrl,
    loadPresetLayout,
    saveCurrentPresetId,
    savePresetLayout,
    saveToStorage,
    shareUrl
  } from './studio/storage';
  import { migrateLayout } from './studio/panelMigration';
  import { createLink, type LinkHandle, type LinkUiState } from './lib/ws';
  import { ingestStatustext } from './studio/messagesFeed';
  import { currentLang, currentLocale, t, toggleLang } from './lib/i18n/lang.svelte';
  import { presetGroupLabel, presetName, presetSummary, shortcutGroupLabel } from './lib/i18n/labels';
  import { ingestDropped, ingestRaw, repushRaw, setRawSource, type RawSource } from './studio/rawFeed';
  import {
    ingestParamsFrame,
    setParamsSource,
    noteAutopilot,
    setParamsTransport,
    endParameterSession,
    onLinkReady,
    type ParamsSource
  } from './studio/paramsFeed';
  import { ingestMissionFrame, missionState, setMissionAvailable, setMissionTransport } from './studio/missionFeed';
  import { ingestLogFrame, onLogLinkReady, setLogAvailable, setLogTransport } from './studio/logFeed';
  import { ingestFilesFrame, setFilesAvailable, setFilesTransport } from './studio/filesFeed';
  import { ingestAnalysisFrame, setAnalysisTransport } from './studio/analysisFeed.svelte.ts';
  import { ingestOsdFrame, setOsdAvailable, setOsdTransport } from './studio/osdFeed';
  import { stopImport } from './studio/paramBackup';
  import { ingestRallyFrame, setRallyAvailable, setRallyTransport } from './studio/rallyFeed';
  import { ingestFenceFrame, setFenceAvailable, setFenceTransport } from './studio/fenceFeed';
  import { ingestConsoleFrame, setConsoleAvailable, setConsoleTransport } from './studio/consoleFeed';
  import {
    ingestPassthroughFrame,
    resetPassthroughState,
    setPassthroughAvailable,
    setPassthroughTransport
  } from './studio/passthroughFeed';
  import { ingestRosFrame, resetRosState, setRosAvailable, setRosTransport } from './studio/rosFeed';
  import { ingestVideoFrame, requestVideoGet, setVideoAvailable, setVideoTransport } from './studio/videoFeed';
  import {
    ingestSigningFrame,
    requestSigningGet,
    setSigningAvailable,
    setSigningTransport
  } from './studio/signingFeed';
  import { ingestGnssFrame, requestGnssGet, setGnssAvailable, setGnssTransport } from './studio/gnssFeed';
  import { ingestNmeaFrame, setNmeaAvailable, setNmeaTransport } from './studio/nmeaFeed';
  import { ingestTrackerFrame, setTrackerAvailable, setTrackerTransport } from './studio/trackerFeed';
  import {
    commandState,
    RESULT_NAMES,
    ingestCommandFrame,
    setCommandAvailable,
    setCommandTransport
  } from './studio/commandFeed';
  import { ingestFirmwareFrame } from './studio/firmwareFeed';
  import { ingestCommandLong, ingestMagCalProgress, ingestMagCalReport } from './studio/calibFeed';
  import { ingestManualError, setManualTransport } from './studio/manualFeed';
  import { ingestGuidedAck, ingestGuidedCancelled, ingestGuidedError } from './studio/guidedFeed';
  import { ingestRtkGps, ingestRtkStatus } from './studio/rtkFeed.svelte.ts';
  import { setStreams } from './studio/streamFeed';
  import { createVoiceEngine, onVoicePrefsChange } from './studio/voice';
  import { encodeParamsList, encodeParamsSearch } from './lib/decode';
  import Timeline from './studio/Timeline.svelte';
  import {
    ingestReplayFrame,
    noteEndpoint,
    noteNotReplay,
    replay,
    requestInfo,
    setReplayTransport,
    setSnapshotRequester
  } from './studio/replay';
  import { addFrameObserver, hasSeen, stats } from './state/telemetry';
  import { framesPerSecond, kbPerSecond, trafficTooltip } from './lib/linkTraffic';
  import {
    formatRetryCountdown,
    linkActionKind,
    linkActionLabel,
    linkCommandErrorText,
    linkErrorText,
    linkRetryHint,
    linkStatusText,
    probeProgressText
  } from './lib/linkUi';
  import FlightStatus from './studio/FlightStatus.svelte';
  import { resetPrecisePos, setPrecisePos } from './state/precisePos';
  import type { ControlFrame, LinkPhase, LinkStatusFrame, VehicleInfoFrame } from './lib/decode';
  import { F_ARMED, F_AUTOPILOT, F_BATT_REMAIN, F_CUSTOM_MODE, modeName } from './lib/vehicleMode';
  // 飞控身份的共享落点：参数面板要靠它说清「pdef 与固件不匹配」是跟哪个版本不匹配
  import { noteVehicleInfo } from './lib/vehicleInfo';

  type Source = 'url' | 'storage' | 'preset';

  /** 站内 AI 属于 extended 的 domain-ai：非 extended 构建直接不挂载组件（onMount 不会探测 /ai/status） */
  const HAS_AI_DOCK = isDomainEnabled('domain-ai');

  /**
   * 没有任何存档时用哪套预设。
   *
   * 以前按屏幕分叉（手机给 'mobile'、桌面给 'flight'），但那套 'mobile' 预设
   * 在统一成一屏单列之后已经删除，分叉只剩一个**指向不存在 id** 的分支 ——
   * presetById('mobile') 返回 undefined，兜底回 flight，等于白写。
   * 现在所有预设都是「一屏单列 + 按份额分高」，两种屏看到的是同一份东西，不再分叉。
   */
  function defaultPresetId(): string {
    return 'flight';
  }

  /**
   * 观看方式：**一屏概览**（true）还是**滚动阅读**（false）。
   *
   * 默认一屏：预设的份额就是按"整屏看全"算的，切过去不该还要先滚两屏找面板。
   * 滚动阅读留给"我要在参数表里连续翻 30 行"这种场面，在顶栏「⋯」里切。
   */
  const FIT_KEY = 'rgcs.view.fit';
  function loadFitMode(): boolean {
    try {
      return window.localStorage.getItem(FIT_KEY) !== '0';
    } catch {
      return true;
    }
  }
  function saveFitMode(): void {
    try {
      window.localStorage.setItem(FIT_KEY, fitMode ? '1' : '0');
    } catch {
      /* 隐私模式：不落盘，本次会话照常 */
    }
  }

  /** 单格 / 分格。默认单格 —— 分格在 375 px 高的屏上每块都不可用（见 singleView 的注释） */
  const SINGLE_KEY = 'rgcs.view.single';
  function loadSingleView(): boolean {
    try {
      return window.localStorage.getItem(SINGLE_KEY) !== '0';
    } catch {
      return true;
    }
  }
  function saveSingleView(): void {
    try {
      window.localStorage.setItem(SINGLE_KEY, singleView ? '1' : '0');
    } catch {
      /* 同上 */
    }
  }

  /**
   * 去掉「地图 + 独立 HUD 面板」这种重复搭配。
   *
   * 必须在**所有加载路径**上做，而不只是预设展开时：用户手里的布局存在
   * localStorage（或从分享链接来），那里面还留着旧组合。只在 presets 里修，
   * 老用户刷新一次看到的仍然是两个姿态仪 —— 因为它们根本不走预设这条路径。
   */
  function dedupeHud(doc: LayoutDoc): LayoutDoc {
    const root = dropHudWhenMapPresent(doc.root);
    return root === doc.root ? doc : { ...doc, root };
  }

  /**
   * 布局"代数"。改布局形态（三列手排 → 一屏网格 → 单格页签）时要加一。
   *
   * 为什么需要：localStorage 里的旧布局会**一直赢过新预设**，于是每次改完 UI，
   * 老用户看到的仍然是上次存下的三列结构 —— 界面上看着像"改了没用"。
   * 代数对不上就把存储丢掉、用新预设重建一次。自定义布局会因此丢一次，
   * 但旧结构在新手机上本来就摆不下。
   */
  const LAYOUT_GEN = '2';
  function layoutGenCurrent(): boolean {
    try {
      if (window.localStorage.getItem('rgcs.layoutGen') === LAYOUT_GEN) return true;
      window.localStorage.setItem('rgcs.layoutGen', LAYOUT_GEN);
      return false;
    } catch {
      return true;
    }
  }

  /** 优先级：分享链接 > 本地存储 > 预设（见 studio/storage.ts 头注释） */
  function initialLayout(): { doc: LayoutDoc; source: Source; presetId: string | null } {
    const fromUrl = loadFromUrl(location.search);
    // 分享链接里的旧面板类型也要接住（链接可能是几天前生成的）
    if (fromUrl !== null) return { doc: dedupeHud(migrateLayout(fromUrl).doc), source: 'url', presetId: null };
    // 代数对不上：丢掉旧布局，下面走预设那条路
    const genOk = layoutGenCurrent();
    const stored = genOk ? loadFromStorage() : null;
    if (!genOk) {
      clearStorage();
      // 视图偏好也跟着重置：旧代数下用户可能把"分格"存下来了，
      // 而那正是新界面里最挤的形态
      try {
        window.localStorage.removeItem('rgcs.view.single');
        window.localStorage.removeItem('rgcs.view.fit');
      } catch {
        /* 隐私模式 */
      }
    }
    const old = loadCurrentPresetId();
    if (stored && (old === 'servo-relay' || old === 'imu')) {
      const sensors = old === 'imu';
      const id = sensors ? 'sensors' : 'hardware';
      const target = sensors ? 'calib' : 'actuators';
      const preset = presetById(id);
      if (preset) {
        const saved = loadPresetLayout(id);
        const doc = saved ? dedupeHud(migrateLayout(saved).doc) : preset.build();
        const active = savedPanel(old, stored);
        let section = sensors ? 'accel' : 'servo';
        walkPanels(stored.root, (p) => {
          if (p.id !== active) return;
          if (p.type === 'compasscal') section = 'compass';
          if (p.type === 'def-relay') section = 'relay-config';
          if (p.type === 'actuators' && typeof p.config.section === 'string') section = p.config.section;
        });
        walkPanels(doc.root, (p) => {
          if (p.type !== target) return;
          p.config.section = section;
          if (sensors) p.config.sensorConfig = false;
          try {
            localStorage.setItem('rgcs.active.' + id, JSON.stringify({ id: p.id, type: p.type }));
          } catch {
            /* 存储不可用 */
          }
        });
        saveToStorage(doc);
        saveCurrentPresetId(id);
        return { doc, source: 'storage', presetId: id };
      }
    }
    if (stored !== null) {
      const m = migrateLayout(stored);
      const doc = dedupeHud(m.doc);
      // 迁移与去重结果都写回：否则每次刷新都要再算，而且用户下次打开还是旧的
      if (m.changed || doc !== m.doc) saveToStorage(doc);
      // 记着「这份布局是从哪套预设改出来的」：刷新后再编辑要能写回那套的存档
      return { doc, source: 'storage', presetId: loadCurrentPresetId() };
    }
    const id = defaultPresetId();
    const saved = loadPresetLayout(id);
    // 预设的存档**也要迁移**：那是用户以前改过的那份布局，里面可能还留着
    // 已删除的面板类型（例如 def-attitude）。只迁移 localStorage 那份的话，
    // 用户看到的就是一块「这个面板不可用（可能是旧版本留下的）」。
    const doc =
      saved !== null
        ? (() => {
            const m = migrateLayout(saved);
            if (m.changed) savePresetLayout(id, m.doc);
            return dedupeHud(m.doc);
          })()
        : (presetById(id) ?? presetById('flight')!).build();
    return { doc, source: 'preset', presetId: id };
  }

  let positionSystem = 0;
  const initial = initialLayout();

  // 布局是低频状态：只在用户操作时变，和遥测完全无关（PITFALLS F2）。
  let layout = $state<LayoutDoc>(initial.doc);
  let editing = $state(false);
  let layoutSource = $state<Source>(initial.source);
  /** 当前这份布局是从哪套预设改出来的（null = 分享链接导入的自定义布局） */
  let currentPresetId = $state<string | null>(initial.presetId);
  /** 一屏概览 / 滚动阅读（只在「分格」视图下有意义） */
  let fitMode = $state(loadFitMode());
  /**
   * 视图：**单格**（默认）还是**分格**。
   *
   * 为什么默认单格：真机是 834×375 的横屏 —— 分 4 格时每格只有 409×159，
   * 减掉标题栏剩 131 px，任何面板都得滚着看，"一屏看全"变成"一屏全看不清"。
   * 单格下一块面板拿到 834×330（一样零滚动），切换靠下面那条页签。
   * 想同时看几块就在「⋯ → 分格」里切回去。
   */
  let singleView = $state(loadSingleView());
  /** 单格视图里当前是哪一块（null = 还没选，取布局里的第一块） */
  function savedPanel(preset: string | null, doc: LayoutDoc): string | null {
    if (!preset) return null;
    try {
      const raw = localStorage.getItem('rgcs.active.' + preset);
      if (!raw) return null;
      const saved = JSON.parse(raw);
      const panels: { id: string; type: string }[] = [];
      walkPanels(doc.root, (p) => panels.push(p));
      return panels.find((p) => p.id === saved.id)?.id ?? panels.find((p) => p.type === saved.type)?.id ?? null;
    } catch {
      return null;
    }
  }

  let activeId = $state<string | null>(savedPanel(initial.presetId, initial.doc));

  /** 布局里的全部面板，按布局顺序（= 预设里"主 → 次"的顺序） */
  const panelList = $derived.by(() => {
    const out: { id: string; type: string; title: string }[] = [];
    walkPanels(layout.root, (p) => out.push({ id: p.id, type: p.type, title: getPanel(p.type)?.title ?? p.type }));
    return out;
  });

  /**
   * 传给 Layout 的放大目标 —— **必须同时满足"在单格视图"和"在布局里真实存在"**。
   *
   * 切预设 / 关掉这块之后 activeId 会指向不存在的节点，
   * 那时 Layout 会把所有格都 display:none，用户看到的就是白屏。
   * 布局里一块都没有时退回 null（分格视图照常显示）。
   */
  const activePanelId = $derived(
    singleView && panelList.length > 0
      ? activeId !== null && panelList.some((p) => p.id === activeId)
        ? activeId
        : panelList[0]!.id
      : null
  );
  $effect(() => {
    const panel = panelList.find((p) => p.id === activePanelId);
    if (!currentPresetId || !panel) return;
    try {
      localStorage.setItem('rgcs.active.' + currentPresetId, JSON.stringify({ id: panel.id, type: panel.type }));
    } catch {
      // 隐私模式下仍可正常切换。
    }
  });

  const planning = $state<Parameters<typeof setPlanning>[0]>({ mode: null, mapId: null });
  setPlanning(planning);
  $effect(() => {
    const type = panelList.find((p) => p.id === activePanelId)?.type;
    const maps = panelList.filter((p) => p.type === 'map');
    const pair =
      currentPresetId === 'planner' &&
      !editing &&
      maps.length === 1 &&
      panelList.filter((p) => p.type === type).length === 1;
    planning.mode = pair && (type === 'fence' || type === 'rally') ? type : null;
    planning.mapId = planning.mode ? maps[0]!.id : null;
  });

  /** 顶栏「⋯」浮层 */
  let moreOpen = $state(false);
  /**
   * 顶栏收起。真机上顶栏 33 px ≈ 一张牌子的高度；飞行时它是"看一眼状态"的东西，
   * 收起后靠页签条左端那个 ▾ 唤回。持久化：收起一次就别每次开机都弹回来。
   */
  let barHidden = $state(loadBarHidden());
  function loadBarHidden(): boolean {
    try {
      return window.localStorage.getItem('rgcs.view.barhidden') === '1';
    } catch {
      return false;
    }
  }
  function setBarHidden(v: boolean): void {
    barHidden = v;
    try {
      window.localStorage.setItem('rgcs.view.barhidden', v ? '1' : '0');
    } catch {
      /* 隐私模式 */
    }
  }
  let hint = $state('');
  let commandNotice = $state('');
  let commandError = $state(false);

  let ui = $state({
    missionLocal: 0,
    missionRemote: 0,
    missionTouched: false,
    missionAvailable: false,
    link: 'disconnected' as LinkUiState,
    rxFps: 0,
    seq: -1,
    drop: 0,
    seen: 0,
    // 链路上下行 1 秒窗口（stats 帧）；null = 还没收到可用的链路统计。
    linkRxBytesPerS: null as number | null,
    linkRxFramesPerS: null as number | null,
    linkTxBytesPerS: null as number | null,
    linkTxFramesPerS: null as number | null,
    server: '',
    proto: 0,
    /** 数据源：live / replay（从 status.endpoint 与 replay.* 帧综合判断） */
    datasource: 'unknown' as 'unknown' | 'live' | 'replay',
    endpoint: '',
    /** 飞控模式名（status.mode，§3 field 43 的字符串落点） */
    mode: '',
    /**
     * 飞控身份（vehicle.info）。`null` = 还没收到。
     *
     * 取自 AUTOPILOT_VERSION，每条链路只请求一次，
     * 所以 `hello` 里也带一份——否则刷新页面后这里永远是空的。
     */
    vehicle: null as VehicleInfoFrame | null,
    lastError: ''
  });

  // ---- 连接管理：不重启 gcsd 就能换数据源 ----
  //
  // 这里**不放预设清单**。原来那五个固定项（SITL / UDP 14550 / COM3 ...）看着方便，
  // 实际是让人在一堆跟自己无关的条目里找，而且一旦哪一项写死错了（比如 COM3 根本
  // 不存在），点它就是一次失败的连接，还看不出错在哪。
  //
  // 取而代之两条路：
  //   1. 「自动连接」—— 后端按 Mission Planner 的顺序挨个探测（TCP 5760/5763/5762 →
  //      本机串口 115200/57600 → UDP 14550），找到哪个就连哪个，并把结果告诉你；
  //   2. 「最近使用」—— 只记你自己连过的端点，不是我们猜的。

  let linkOpen = $state(false);

  // ---- 结构化连接表单 ----
  //
  // 为什么做成表单而不是让用户手打 `serial:COM14:57600`：
  // 那个格式有三种冒号、顺序还不同（`udpin:0.0.0.0:14550` vs `serial:COM:BAUD`），
  // 现场手打极易出错，而**错一个字符的表现是「连不上」，看不出错在哪**。
  type LinkKind = 'serial' | 'btspp' | 'btle' | 'tcp' | 'udpin' | 'udpout';
  let formKind = $state<LinkKind>('serial');
  let formPort = $state('COM14');
  let formBaud = $state(57600);
  let formHost = $state('127.0.0.1');
  let formNetPort = $state(5760);
  /** BLE 设备名（btle: 后缀） */
  let formBt = $state('');
  /** 扫描到的 BLE 设备（bt.devices 帧） */
  let btDevices = $state<{ name: string; addr: string; rssi: number }[]>([]);
  let btScanning = $state(false);

  /** 本机串口（来自 serial.list）。kind 用来把蓝牙 SPP 口单独分出来 */
  let serialPorts = $state<{ name: string; desc: string; kind?: string }[]>([]);

  const btSppPorts = $derived(serialPorts.filter((p) => p.kind === 'bluetooth'));

  const BAUD_RATES = [57600, 115200, 921600, 460800, 230400, 38400] as const;

  /** 按当前表单拼出 source 字符串。**拼法必须与后端 Endpoint::from_str 一致**。 */
  const formSource = $derived.by(() => {
    switch (formKind) {
      case 'serial':
      case 'btspp':
        // 蓝牙 SPP 配对后就是一个 COM 口，端点写法与普通串口完全一样。
        // 这里不另造 bt: 协议，是因为后端也确实是当串口打开的。
        return 'serial:' + formPort + ':' + formBaud;
      case 'btle':
        return formBt.trim() === '' ? '' : 'btle:' + formBt.trim();
      case 'tcp':
        return 'tcp:' + formHost + ':' + formNetPort;
      case 'udpin':
        return 'udpin:0.0.0.0:' + formNetPort;
      case 'udpout':
        return 'udpout:' + formHost + ':' + formNetPort;
    }
  });

  function refreshSerialPorts(): void {
    controlSink?.(JSON.stringify({ type: 'serial.list' }));
  }

  /**
   * 连接面板打开期间**定时重读串口列表**（2 秒一次）。
   *
   * 为什么不能只靠下拉的 onfocus/onclick：原生 `<select>` 已经被 fancySelect
   * 换成自绘按钮，点那个按钮不会触发原 select 的 focus/click ——
   * 于是列表永远停在"打开面板那一刻"的快照，插了新板子也看不到
   * （用户报的就是「串口号居然不自动更新」）。
   */
  $effect(() => {
    if (!linkOpen) return;
    refreshSerialPorts();
    const t = window.setInterval(refreshSerialPorts, 2000);
    // Esc 关闭连接弹窗（与点击遮罩、右上角 × 一致；不再只能再次点「连接」）
    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Escape') {
        e.stopPropagation();
        linkOpen = false;
      }
    };
    window.addEventListener('keydown', onKey);
    return () => {
      window.clearInterval(t);
      window.removeEventListener('keydown', onKey);
    };
  });
  /** 切换请求提交后的短暂反馈 */
  let linkNote = $state('');
  /**
   * 发控制帧的出口。`link` 是初始化函数里的局部变量，模块级拿不到，
   * 所以这里存一份引用（初始化时赋值）。
   */
  let controlSink: ((text: string) => boolean) | null = null;

  const LINK_LABEL: Record<LinkUiState, string> = {
    connected: 'connected',
    connecting: 'connecting',
    reconnecting: 'reconnecting',
    disconnected: 'disconnected',
    offline: 'offline'
  };

  /**
   * 链路状态 —— 来自 `link.status` 帧（1 Hz + 阶段变化时立即推送）。
   *
   * 为什么不复用 `ui.link`：那个是**浏览器 ↔ gcsd** 的 WebSocket 状态。
   * 用户看到「connected」时以为飞机连上了，其实只是页面连上了本地进程。
   * 真正的飞控链路是这一个，两者必须分开显示。
   */
  let ls = $state({
    phase: 'idle' as LinkPhase,
    endpoint: '',
    hbAge: null as number | null,
    vehicle: false,
    error: '',
    /** 稳定错误码与参数（D-029）：优先按词典渲染；旧后端缺省 ''/{} */
    errorCode: '',
    errorParams: {} as Record<string, string | number>,
    /** 当前目标来源：auto / manual / ''（没有） */
    source: '' as '' | 'auto' | 'manual',
    /** 掉线重连序列：0 = 不在重连；>=1 = 第 N 次重试（等待中或进行中） */
    retryAttempt: 0,
    /** 距下一次重试的秒数；仅 disconnected 且等待时非 null */
    retryInS: null as number | null,
    /** 当前生效的重试间隔（秒）；0 = 只试一轮 */
    retryIntervalS: 0,
    /** auto 探测进度：已完成 / 本轮候选组总数；非探测时 null */
    probeDone: null as number | null,
    probeTotal: null as number | null,
    /** 上次成功建链的端点；旧后端缺省 '' */
    lastOk: '',
    /** 最近使用端点（后端持久化，最多 20，最近在前） */
    recent: [] as string[],
    /** 本轮 auto 候选端点（按优先级扁平；非 auto 为空） */
    candidates: [] as string[]
  });

  /** 链路阶段的短标签（数据源胶囊 / 页面诊断共用）；随全局 locale 切换。 */
  const phaseLabel = $derived.by((): Record<LinkPhase, string> => ({
    idle: t('connection.phase.idle'),
    connecting: t('connection.phase.connecting'),
    connected: t('connection.phase.connected'),
    disconnected: t('connection.phase.disconnected')
  }));

  /** 顶部胶囊的颜色语义：连上但飞控不说话是**警告色**，不是绿色 */
  const phaseColor = $derived(
    ls.phase === 'connected' ? (ls.vehicle ? 'ok' : 'warn') : ls.phase === 'connecting' ? 'wait' : 'off'
  );
  /**
   * 「连上了但飞控不说话」要说出**多久没说话**。
   *
   * 只写「无心跳」时，一次 157 秒的假死（supervisor 任务已经不在了，见 PITFALLS F26）
   * 和刚建链还没收到第一条心跳（0.3 秒）长得一模一样，用户没法判断要不要动手。
   * 有秒数就不同了：3 秒是正常的建链间隙，157 秒是「链路已经死了」。
   */
  let statusAt = 0;
  let statusStale = $state(false);
  /** link.status 的界面快照：纯文案函数只认这个对象（见 lib/linkUi.ts） */
  const linkMeta = $derived({
    phase: ls.phase,
    source: ls.source,
    retryAttempt: ls.retryAttempt,
    retryInS: ls.retryInS,
    retryIntervalS: ls.retryIntervalS,
    probeDone: ls.probeDone,
    probeTotal: ls.probeTotal,
    vehicle: ls.vehicle,
    hbAgeS: ls.hbAge
  });
  const phaseText = $derived(linkStatusText(linkMeta, currentLocale()));
  /** 「断开 / 停止」只有一个文案源；idle 时为 null（不渲染按钮）。kind 用于判断语义，label 用于显示。 */
  const linkActionKindValue = $derived(linkActionKind(ls.phase));
  const linkAction = $derived(linkActionLabel(ls.phase, currentLocale()));
  const probeText = $derived(probeProgressText(ls.probeDone, ls.probeTotal, currentLocale()));
  const retryCountdown = $derived(formatRetryCountdown(ls.retryInS, ls.retryAttempt, currentLocale()));
  const retryHint = $derived(linkRetryHint(ls.retryIntervalS, currentLocale()));
  /** 候选端点概括：太长时只列前 6 个，其余用「…」收尾（数量另外标） */
  const candidateText = $derived.by(() => {
    const list = ls.candidates;
    if (list.length === 0) return '';
    const head = list.slice(0, 6).join(' → ');
    return list.length > 6 ? head + ' …' : head;
  });
  /** 当前连接错误的展示文案：有 error_code 走词典（zh-CN/en），旧后端/未知码回退 error 原句（D-029）。 */
  const linkError = $derived(
    linkErrorText({ error: ls.error, error_code: ls.errorCode, error_params: ls.errorParams }, currentLocale())
  );
  const linkTip = $derived(
    [
      t('shell.linkTip.pageToGcsd', { state: LINK_LABEL[ui.link] ?? ui.link }),
      t('shell.linkTip.gcsdToFc', { state: linkStatusText(linkMeta, currentLocale()) }),
      ls.source === 'auto'
        ? probeText !== ''
          ? t('shell.linkTip.sourceAutoWith', { progress: probeText })
          : t('shell.linkTip.sourceAuto')
        : ls.source === 'manual'
          ? t('shell.linkTip.sourceManual')
          : '',
      ls.endpoint ? t('shell.linkTip.endpoint', { endpoint: ls.endpoint }) : '',
      ls.hbAge === null ? t('shell.linkTip.hbNone') : t('shell.linkTip.hbAgo', { age: ls.hbAge.toFixed(1) }),
      t('shell.linkTip.retryInterval', { hint: linkRetryHint(ls.retryIntervalS, currentLocale()) }),
      ls.lastOk ? t('shell.linkTip.lastOk', { endpoint: ls.lastOk }) : '',
      linkError ? t('shell.linkTip.lastError', { error: linkError }) : ''
    ]
      .filter((x) => x !== '')
      .join('\n')
  );

  /**
   * 顶部只留**一个**胶囊：把「页面 ↔ gcsd ↔ 飞控」压成一句。
   *
   * 原来拆成两个（一个 WS 状态 + 一个链路状态），两个都写 connected 时现场看起来
   * 就是「同一个字段显示了两次」，而且很容易被读成「飞机连上了」。现在一句话
   * 交代完整条链路；细节（端点、心跳秒数、上次错误）放 hover。
   */
  const pillText = $derived.by(() => {
    if (ui.link !== 'connected') return LINK_LABEL[ui.link] ?? ui.link;
    if (ui.datasource === 'replay') return t('shell.pill.replay');
    if (statusStale) return t('shell.pill.stale');
    return linkStatusText(linkMeta, currentLocale());
  });
  const pillTone = $derived.by(() => {
    if (ui.link !== 'connected') return 'off';
    if (statusStale || ui.datasource === 'replay') return 'warn';
    if (ls.phase === 'connected') return ls.vehicle ? 'ok' : 'warn';
    if (ls.phase === 'connecting' || ls.phase === 'disconnected') return 'wait';
    return 'off';
  });

  /** 流量数字只在真实链路 connected 且后端已发来 `stats` 新字段时显示，否则 —。 */
  const linkTrafficLive = $derived(
    ls.phase === 'connected' &&
      ui.datasource !== 'replay' &&
      ui.linkRxBytesPerS !== null &&
      ui.linkRxFramesPerS !== null &&
      ui.linkTxBytesPerS !== null &&
      ui.linkTxFramesPerS !== null
  );
  /** 悬停详情：方向/口径 + 原来的页面内部计数（seq/页面丢帧/字段）。 */
  const trafficTitle = $derived(
    trafficTooltip(
      {
        rxBytesPerS: linkTrafficLive ? (ui.linkRxBytesPerS ?? NaN) : NaN,
        rxFramesPerS: linkTrafficLive ? (ui.linkRxFramesPerS ?? NaN) : NaN,
        txBytesPerS: linkTrafficLive ? (ui.linkTxBytesPerS ?? NaN) : NaN,
        txFramesPerS: linkTrafficLive ? (ui.linkTxFramesPerS ?? NaN) : NaN
      },
      { fps: ui.rxFps, seq: ui.seq, drop: ui.drop, seen: ui.seen },
      currentLocale()
    )
  );

  /** 提交切换请求。失败时不关浮层，让用户能改输入再试。 */
  function switchLink(source: string): void {
    const s = source.trim();
    if (s === '') {
      linkNote = t('shell.link.note.noEndpoint');
      return;
    }
    const ok = controlSink?.(JSON.stringify({ type: 'link.connect', source: s })) ?? false;
    linkNote = ok ? '' : t('shell.link.note.noConnectionSwitch');
  }

  /**
   * 断开 / 停止：connected 时断开已连上的链路；connecting（含 auto 探测）与
   * disconnected（等下一次重试）时同一条 link.disconnect 会取消探测、停止重试并回到 idle。
   */
  function disconnectLink(): void {
    const stopping = ls.phase === 'connecting' || ls.phase === 'disconnected';
    const ok = controlSink?.(JSON.stringify({ type: 'link.disconnect' })) ?? false;
    linkNote = ok ? (stopping ? t('shell.link.note.stoppedAuto') : '') : t('shell.link.note.noConnectionDisconnect');
  }

  /** 自动连接（对标 Mission Planner 的 AutoConnect） */
  function autoConnect(): void {
    switchLink('auto');
  }

  /** 扫 BLE 设备 */
  function scanBt(): void {
    btScanning = true;
    controlSink?.(JSON.stringify({ type: 'bt.scan', secs: 3 }));
    // 3 秒扫描 + 一点传输余量；后端扫完会推 bt.devices / bt.error，这里只防「一直转」
    window.setTimeout(() => (btScanning = false), 6000);
  }

  /** 飞控身份的 hover 详情。板名不编——board_version 只是一串编号 */
  function vehicleTip(v: VehicleInfoFrame): string {
    return [
      t('shell.vehicleTip.firmware', { name: v.fw_name, version: v.fw_version }),
      t('shell.vehicleTip.vehicleType', { name: v.vehicle_type_name }),
      t('shell.vehicleTip.middleware', { version: v.middleware_version }),
      t('shell.vehicleTip.os', { version: v.os_version }),
      'board_version ' + v.board_version,
      'vendor ' + v.vendor_id + ' / product ' + v.product_id,
      'uid ' + v.uid
    ].join('\n');
  }

  function findPanel(node: LayoutNode, id: string): { type: string; config: Record<string, unknown> } | null {
    if (node.kind === 'panel') return node.id === id ? node : null;
    for (const child of node.children) {
      const hit = findPanel(child, id);
      if (hit !== null) return hit;
    }
    return null;
  }

  /** 拆分出来的新面板：和当前面板不同才有意义（hud↔map 互拆最常用） */
  function splitTypeFor(current: string): string {
    if (current === 'hud') return 'map';
    if (current === 'map') return 'hud';
    return 'hud';
  }

  function persist(): void {
    saveToStorage(layout);
    // **按预设分别存**：只存「当前这一份」的话，切到别的预设再切回来，
    // 就会用 preset.build() 重建默认值，用户刚才的编辑全没了（实测就是这么丢的）。
    if (currentPresetId !== null) savePresetLayout(currentPresetId, layout);
    layoutSource = 'preset';
  }

  const actions: PanelActions = {
    split(id, direction) {
      const target = findPanel(layout.root, id);
      const type = splitTypeFor(target?.type ?? 'hud');
      const cfg = getPanel(type)?.defaultConfig ?? {};
      const next = splitPanel(layout.root, id, direction, type, cfg);
      layout.root = next;
      persist();
    },
    close(id) {
      const next = removePanel(layout.root, id);
      if (next === null) {
        hint = t('shell.hint.lastPanel');
        return;
      }
      layout.root = next;
      persist();
    },
    changeType(id, type) {
      const cfg = getPanel(type)?.defaultConfig ?? {};
      // **接返回值**：changePanelType 现在返回新对象（不可变更新），
      // 原地改不会让 Svelte 知道变了——那正是"切换失败"的根因。
      layout.root = changePanelType(layout.root, id, type, cfg);
      persist();
    },
    changeConfig(id, patch) {
      const node = findPanel(layout.root, id);
      if (node === null) return;
      node.config = { ...node.config, ...patch };
      persist();
    },
    expand(id) {
      // 单格视图里按 ⤢ = "给我看全部"；分格视图里按 ⤢ = "把这一块撑满"
      if (singleView && activePanelId === id) {
        singleView = false;
        saveSingleView();
        return;
      }
      singleView = true;
      saveSingleView();
      activeId = id;
    },
    changed() {
      persist();
    }
  };

  function readPresets(key: string): string[] {
    try {
      const ids = JSON.parse(localStorage.getItem(key) ?? '[]');
      if (Array.isArray(ids))
        return [
          ...new Set<string>(
            ids
              .map((id) => (id === 'servo-relay' ? 'hardware' : id === 'imu' ? 'sensors' : id))
              .filter((id) => PRESETS.some((p) => p.id === id))
          )
        ];
    } catch {
      /* 存储不可用时使用本次会话 */
    }
    return [];
  }
  let favorites = $state(readPresets('rgcs.layouts.favorites'));
  let recent = $state(readPresets('rgcs.layouts.recent'));
  const shortcuts = $derived([
    { label: shortcutGroupLabel('favorites', currentLocale()), ids: favorites },
    { label: shortcutGroupLabel('recent', currentLocale()), ids: recent.filter((id) => !favorites.includes(id)) }
  ]);
  /** 预设的显示文案（locale 感知；id/name 数据不变）。 */
  function pName(p: { id: string; name: string } | undefined | null): string {
    return p ? presetName(p.id, p.name, currentLocale()) : '';
  }
  function pSummary(p: { id: string; summary: string }): string {
    return presetSummary(p.id, p.summary, currentLocale());
  }
  function pGroup(g: string): string {
    return presetGroupLabel(g, g, currentLocale());
  }
  /** 当前布局名：预设按 id 翻译，自定义布局保留原名。 */
  const layoutTitle = $derived(
    currentPresetId !== null
      ? pName(presetById(currentPresetId) ?? { id: currentPresetId, name: layout.name })
      : layout.name
  );

  function saveIds(key: string, ids: string[]): void {
    try {
      localStorage.setItem(key, JSON.stringify(ids));
    } catch {
      /* 仅在本次会话生效 */
    }
  }
  function toggleFavorite(): void {
    const id = currentPresetId;
    if (!id) return;
    favorites = favorites.includes(id) ? favorites.filter((x) => x !== id) : [id, ...favorites];
    saveIds('rgcs.layouts.favorites', favorites);
  }

  function applyPreset(id: string): void {
    const preset = presetById(id);
    if (preset === undefined) return;
    // 这套预设改过就用改过的，没改过才用默认布局。
    // 存档同样要迁移（旧 type 会被摘掉/换掉），否则切过去就是一块「面板不可用」。
    const saved = loadPresetLayout(id);
    if (saved !== null) {
      const m = migrateLayout(saved);
      if (m.changed) savePresetLayout(id, m.doc);
      layout = dedupeHud(m.doc);
    } else {
      layout = preset.build();
    }
    recent = [id, ...recent.filter((x) => x !== id)].slice(0, 4);
    saveIds('rgcs.layouts.recent', recent);
    currentPresetId = id;
    activeId = savedPanel(id, layout);
    saveCurrentPresetId(id);
    persist();
  }

  function exportLayout(): void {
    const blob = new Blob([JSON.stringify(layout, null, 2)], { type: 'application/json' });
    downloadBlob('rgcs-layout.json', blob);
  }

  function importLayout(file: File): void {
    const reader = new FileReader();
    reader.onload = () => {
      try {
        // 导入别人的布局和读 URL 参数一样不可信，走同一套校验
        const ok = validateLayout(JSON.parse(String(reader.result)));
        if (ok === null) {
          hint = t('shell.hint.importInvalid');
          return;
        }
        // 导入的布局可能来自更高档发行版或旧版本：迁移旧类型并按当前发行版净化（禁用面板剔除 / 兜底 hud）
        layout = dedupeHud(migrateLayout(ok).doc);
        activeId = null;
        // 导入的是「别人的布局」，不挂到任何预设上，否则会把当前预设的存档覆盖掉
        currentPresetId = null;
        saveCurrentPresetId(null);
        saveToStorage(layout);
        layoutSource = 'preset';
        hint = t('shell.hint.imported');
      } catch {
        hint = t('shell.hint.importParse');
      }
    };
    reader.readAsText(file);
  }

  function copyShareLink(): void {
    const url = shareUrl(layout, location.search);
    const p = navigator.clipboard?.writeText(url);
    if (p === undefined) {
      window.prompt(t('shell.hint.copyLinkPrompt'), url);
      return;
    }
    void p.then(
      () => {
        hint = t('shell.hint.shareCopied');
      },
      () => {
        window.prompt(t('shell.hint.copyLinkPrompt'), url);
      }
    );
  }

  function resetLayout(): void {
    // 只重置**当前这一套**：别的预设的编辑不该被一起清掉
    const id = currentPresetId ?? defaultPresetId();
    clearPresetLayout(id);
    clearStorage();
    const preset = presetById(id) ?? presetById('flight')!;
    layout = preset.build();
    activeId = null;
    currentPresetId = preset.id;
    saveCurrentPresetId(preset.id);
    layoutSource = 'preset';
    hint = t('shell.hint.resetPreset', { name: pName(preset) });
  }

  /** 切语言：同时通知已连接的后端（D-032），让后续错误/分析结果按新语言生成。 */
  function onLangClick(): void {
    toggleLang();
    controlSink?.(JSON.stringify({ type: 'lang.set', locale: currentLocale() === 'en' ? 'en' : 'zh-CN' }));
  }

  onMount(() => {
    // 语音播报（studio/voice.ts）：默认关闭，开关在设置抽屉里，只存本机 localStorage。
    // 遥测观察者只在字段首次出现或值变化时喂给 voice；要不要播由 voice 状态机判断（初值只建基线）。
    const voice = createVoiceEngine();
    const offVoicePrefs = onVoicePrefsChange((prefs) => voice.setPrefs(prefs));
    // decode 的 dirty 只在值**变化**时置位（decode.ts §1 规则 4）：armed=false / custom_mode=0
    // 这类「初值就是 0」的字段首次到达不会脏，所以首帧还要各补一次基线，否则第一次解锁 / 切换模式会被当成初值漏报。
    let voiceArmedSeen = false;
    let voiceModeSeen = false;
    const offVoiceTelemetry = addFrameObserver((values, dirty) => {
      if (hasSeen(F_ARMED) && (dirty[F_ARMED] === 1 || !voiceArmedSeen)) {
        voiceArmedSeen = true;
        voice.onArmed(values[F_ARMED]! > 0.5);
      }
      if (dirty[F_BATT_REMAIN] === 1) voice.onBatteryPct(values[F_BATT_REMAIN]!);
      if (
        hasSeen(F_CUSTOM_MODE) &&
        hasSeen(F_AUTOPILOT) &&
        (dirty[F_CUSTOM_MODE] === 1 || dirty[F_AUTOPILOT] === 1 || !voiceModeSeen)
      ) {
        voiceModeSeen = true;
        // 模式名 = 固件(autopilot) + custom_mode 经 vehicleMode.modeName 翻译。
        // status.mode 后端当前恒为 None，不能当数据源。
        const autopilot = Math.round(values[F_AUTOPILOT]!);
        const customMode = Math.round(values[F_CUSTOM_MODE]!);
        voice.onMode(modeName(autopilot, customMode));
      }
    });
    // 页面隐藏时停止正在念的内容；回到前台不补报隐藏期间的旧变化（状态机基线照常更新）。
    const onVoiceVisibility = (): void => {
      if (document.visibilityState === 'hidden') voice.cancel();
    };
    document.addEventListener('visibilitychange', onVoiceVisibility);

    /**
     * 把一帧 link.status（或 hello.link）落进 ls。
     *
     * hello 里那份与广播帧同构：刷新页面/断线重连后不必等下一次 1 Hz 广播。
     * 统一连接管理的新字段一并覆盖（旧后端缺省值已由 decode.ts 给好）。
     */
    function applyLinkStatus(frame: LinkStatusFrame): void {
      const changedEndpoint = ls.endpoint !== '' && ls.endpoint !== frame.endpoint;
      if ((!frame.vehicle && ls.vehicle) || changedEndpoint) {
        resetPrecisePos();
        stopImport(t('full.full-studio.app.heartbeatLost'));
        endParameterSession();
      }
      if (frame.vehicle && (!ls.vehicle || changedEndpoint)) onLinkReady();
      statusAt = performance.now();
      statusStale = false;
      ls.phase = frame.phase;
      ls.endpoint = frame.endpoint;
      ls.hbAge = frame.hb_age_s;
      ls.vehicle = frame.vehicle;
      ls.error = frame.error;
      ls.errorCode = frame.error_code;
      ls.errorParams = frame.error_params;
      ls.source = frame.source;
      ls.retryAttempt = frame.retry_attempt;
      ls.retryInS = frame.retry_in_s;
      ls.retryIntervalS = frame.retry_interval_s;
      ls.probeDone = frame.probe_done;
      ls.probeTotal = frame.probe_total;
      ls.lastOk = frame.last_ok;
      ls.recent = frame.recent;
      ls.candidates = frame.candidates;
      voice.onLink({ phase: frame.phase, vehicle: frame.vehicle, hbAgeS: frame.hb_age_s });
      // 端点也同步给「数据源」那一栏：两者本来就是同一个东西
      if (frame.endpoint !== '') ui.endpoint = frame.endpoint;
    }

    // 分享链接只用一次：直接把 ?layout= 从地址栏摘掉。
    // 否则用户改了布局、刷新页面，又会被 URL 里的旧布局覆盖回去（很难解释的"丢布局"）。
    if (initial.source === 'url') {
      const url = new URL(location.href);
      url.searchParams.delete('layout');
      history.replaceState(null, '', url.toString());
    }

    let link: LinkHandle | null = null;
    let rawSource: RawSource | null = null;
    let paramsSource: ParamsSource | null = null;

    {
      link = createLink({
        onState(state) {
          ui.link = state;
          statusAt = performance.now();
          statusStale = false;
          if (state !== 'connected') {
            ls.vehicle = false;
            ls.hbAge = null;
            stopImport(t('full.full-studio.app.connectionLost'));
            endParameterSession();
          }
          // 断线重连后要重新订阅 raw：服务端不保留连接状态（proto/frames.md §4）。
          // 重订的是**当前所有面板意图的并集**，不是某一块面板上次的选择。
          if (state === 'connected') repushRaw();
          // rate 与 position 是服务端全局状态、跨连接保持（proto/replay.md §3 规则 5），
          // 所以每次连上都要重新问一次真实状态，不能假设从头开始。
          if (state === 'connected') requestInfo();
          // 面板 onMount 早于 WS OPEN 时那次 params.list 会被丢掉，这里补一次
          if (state === 'connected') onLinkReady();
          // 链路状态也补问一次：hello 里带的那份可能是断线前的旧值
          if (state === 'connected') controlSink?.(JSON.stringify({ type: 'link.status' }));
          // 任务通道只在真有飞控时可用；回放模式下服务端回 not_supported，
          // 所以直接按连接状态禁用编辑与上传（UI 要说明原因，而不是点了才报错）。
          setMissionAvailable(state === 'connected' && ui.datasource !== 'replay');
          setRallyAvailable(state === 'connected' && ui.datasource !== 'replay');
          setFenceAvailable(state === 'connected' && ui.datasource !== 'replay');
          setConsoleAvailable(state === 'connected' && ui.datasource !== 'replay');
          setPassthroughAvailable(state === 'connected' && ui.datasource !== 'replay');
          if (state !== 'connected') resetPassthroughState();
          // ROS 数据源只依赖页面 ↔ gcsd，不依赖飞控链路/回放；仅拓展版后端启用
          setRosAvailable(state === 'connected' && isDomainEnabled('domain-ros'));
          if (state !== 'connected') resetRosState();
          // 视频控制面只依赖页面↔gcsd：不接飞控/回放也成立
          setVideoAvailable(state === 'connected');
          setSigningAvailable(state === 'connected');
          setGnssAvailable(state === 'connected');
          setNmeaAvailable(state === 'connected');
          setTrackerAvailable(state === 'connected');
          setLogAvailable(state === 'connected');
          setFilesAvailable(state === 'connected');
          setOsdAvailable(state === 'connected' && ui.datasource !== 'replay');
          // 命令通道要真飞控：回放/合成源下服务端回 not_supported（proto/command.md §4）
          setCommandAvailable(state === 'connected' && ls.vehicle && ui.datasource !== 'replay');
          if (state === 'connected') onLogLinkReady();
        },
        onControl(frame: ControlFrame) {
          // replay.* / params.* 各有自己的状态机，先让它们吃掉
          if (ingestReplayFrame(frame)) return;
          if (ingestParamsFrame(frame)) return;
          if (ingestRallyFrame(frame as unknown as { type: string } & Record<string, unknown>)) return;
          if (ingestFenceFrame(frame as unknown as { type: string } & Record<string, unknown>)) return;
          if (ingestConsoleFrame(frame as unknown as { type: string } & Record<string, unknown>)) return;
          if (ingestPassthroughFrame(frame as unknown as { type: string } & Record<string, unknown>)) return;
          if (ingestRosFrame(frame as unknown as { type: string } & Record<string, unknown>)) return;
          if (ingestVideoFrame(frame as unknown as { type: string } & Record<string, unknown>)) return;
          if (ingestSigningFrame(frame as unknown as { type: string } & Record<string, unknown>)) return;
          if (ingestGnssFrame(frame as unknown as { type: string } & Record<string, unknown>)) return;
          if (ingestNmeaFrame(frame as unknown as { type: string } & Record<string, unknown>)) return;
          if (ingestTrackerFrame(frame as unknown as { type: string } & Record<string, unknown>)) return;
          if (ingestMissionFrame(frame as unknown as { type: string } & Record<string, unknown>)) return;
          if (ingestAnalysisFrame(frame)) return;
          if (ingestOsdFrame(frame as unknown as { type: string } & Record<string, unknown>)) return;
          if (ingestFilesFrame(frame as unknown as { type: string } & Record<string, unknown>)) return;
          if (ingestLogFrame(frame)) return;
          if (ingestCommandFrame(frame)) return;
          if (ingestFirmwareFrame(frame)) return;
          if (frame.type === 'hello') {
            ui.server = frame.server;
            ui.proto = frame.proto;
            // hello 里可能带一份 vehicle：那条消息每条链路只请求一次，
            // 不在这里恢复的话刷新页面后状态栏就空了
            if (frame.vehicle !== undefined) {
              ui.vehicle = frame.vehicle;
              noteVehicleInfo(frame.vehicle);
              // 元数据源跟着固件走：知道是 PX4 就要按 PX4 的参数表重拉一次
              noteAutopilot(frame.vehicle.autopilot);
            }
            // 数据流表：目标 vs 实际的「目标」那一半
            if (frame.streams !== undefined) setStreams(frame.streams);
            // hello 里带一份当前链路快照（与 link.status 同构）：刷新/重连后不用等下一次广播
            if (frame.link !== undefined) applyLinkStatus(frame.link);
            // 视频状态不随 hello 下发，收到 hello 后主动要一次（面板挂载时可能主 WS 还没就绪）
            requestVideoGet();
            // 签名状态在 hello 里也带了一份（解析器会忽略扩展字段）；再主动要一次当前快照，
            // 保证刷新页面/重连后签名徽标立刻反映运行链路（后端只回给请求者，不广播）。
            requestSigningGet();
            // GNSS 完整性：收到 hello 后主动要一次最新快照（附 age_ms；无数据时 available:false）。
            requestGnssGet();
          } else if (frame.type === 'status') {
            positionSystem = frame.sysid;
            noteEndpoint(frame.endpoint);
            ui.endpoint = frame.endpoint;
            if (frame.mode !== undefined) ui.mode = frame.mode;
          } else if (frame.type === 'error') {
            if (frame.code === 'not_replay') noteNotReplay();
            if (frame.code === 'auth_failed') {
              // 直接告诉用户怎么解决，而不是把后端的原文丢到状态栏
              ui.lastError = t('errors.link.tokenRequired');
            } else {
              ui.lastError = frame.code + (frame.message ? ': ' + frame.message : '');
            }
          } else if (frame.type === 'link.error') {
            // 命令级错误（bad_request / busy / not_switchable）；bad_endpoint 的详细原因已由 link.status.error 带出。
            const note = linkCommandErrorText(frame.code, currentLocale());
            if (note !== '') linkNote = note;
          } else if (frame.type === 'link.status') {
            applyLinkStatus(frame);
          } else if (frame.type === 'link.disconnected') {
            linkNote =
              ls.phase === 'connecting' || ls.phase === 'disconnected'
                ? t('shell.link.note.stoppedAuto')
                : t('shell.link.note.disconnected');
          } else if (frame.type === 'stats') {
            // 1 秒 MAVLink 窗口 → 顶栏 HUD。旧版 gcsd 没这四项时 linkRatesKnown=false（显示 —）。
            if (
              frame.rx_bytes_per_s !== undefined &&
              frame.rx_frames_per_s !== undefined &&
              frame.tx_bytes_per_s !== undefined &&
              frame.tx_frames_per_s !== undefined
            ) {
              stats.linkRxBytesPerS = frame.rx_bytes_per_s;
              stats.linkRxFramesPerS = frame.rx_frames_per_s;
              stats.linkTxBytesPerS = frame.tx_bytes_per_s;
              stats.linkTxFramesPerS = frame.tx_frames_per_s;
              stats.linkRatesKnown = true;
            } else {
              stats.linkRatesKnown = false;
            }
            // 高精度位置搭在 1 Hz 的 stats 帧上（f64）。地图画轨迹用它 ——
            // 用 f32 的遥测字段会是一格一格的锯齿（经度分辨率约 0.85 m）。
            if (frame.lat !== undefined && frame.lon !== undefined) {
              setPrecisePos(frame.lat, frame.lon);
            }
          } else if (frame.type === 'rtk.status') {
            ingestRtkStatus(frame);
          } else if (frame.type === 'rtk.gps') {
            ingestRtkGps(frame);
          } else if (frame.type === 'bt.devices') {
            btDevices = frame.devices;
            btScanning = false;
            if (frame.devices.length === 0) linkNote = t('shell.link.note.bleNone');
            else if (formBt === '' && frame.devices[0] !== undefined) formBt = frame.devices[0].name;
          } else if (frame.type === 'bt.error') {
            btScanning = false;
            linkNote = linkErrorText(
              { error: frame.message, error_code: frame.error_code, error_params: frame.error_params },
              currentLocale()
            );
          } else if (frame.type === 'serial.ports') {
            serialPorts = frame.ports;
            // 第一次拿到列表时，如果当前值不在列表里就自动选中第一个——
            // 让用户少点一次
            // 选一个「最可能是飞控」的口：USB 优先，其次未知，蓝牙 SPP 最后。
            // 用户点开下拉之前就该看到一个合理的默认值。
            if (frame.ports.length > 0 && !frame.ports.some((p) => p.name === formPort)) {
              const rank = (k?: string) => (k === 'usb' ? 0 : k === 'bluetooth' ? 2 : 1);
              const sorted = [...frame.ports].sort((a, b) => rank(a.kind) - rank(b.kind));
              formPort = sorted[0]!.name;
            }
          } else if (frame.type === 'vehicle.info') {
            ui.vehicle = frame;
            noteVehicleInfo(frame);
            noteAutopilot(frame.autopilot);
          } else if (frame.type === 'guided.ack') {
            ingestGuidedAck(frame);
          } else if (frame.type === 'guided.error') {
            ingestGuidedError(frame);
          } else if (frame.type === 'guided.cancelled') {
            ingestGuidedCancelled(frame);
          } else if (frame.type === 'manual.error') {
            // 两个参数分开传：`not_armed`/`forbidden` 要翻译成中文
            ingestManualError(frame.code, frame.message);
          } else if (frame.type === 'statustext') {
            ingestStatustext(frame);
            voice.onStatustext(frame.severity, frame.text);
          } else if (frame.type === 'command.long') {
            ingestCommandLong(frame);
          } else if (frame.type === 'magcal.progress') {
            ingestMagCalProgress(frame);
          } else if (frame.type === 'magcal.report') {
            ingestMagCalReport(frame);
          } else if (frame.type === 'raw') {
            if (
              frame.msg === 'GLOBAL_POSITION_INT' &&
              positionSystem > 0 &&
              frame.sysid === positionSystem &&
              frame.compid === 1
            ) {
              const { lat, lon } = frame.fields;
              if (typeof lat === 'number' && typeof lon === 'number' && Number.isInteger(lat) && Number.isInteger(lon))
                setPrecisePos(lat / 1e7, lon / 1e7, true);
            }
            ingestRaw(frame);
          } else if (frame.type === 'raw.dropped') {
            ingestDropped(frame.dropped);
          } else if (frame.type === 'raw.error') {
            console.warn('[raw] ' + frame.code + ': ' + frame.message);
          }
        }
      });
      controlSink = (text: string) => link?.sendControl(text) ?? false;
      // 手动控制走同一条控制通道，但语义独立（见 manualFeed.ts 顶部）
      setManualTransport(controlSink);
      link.start();
      rawSource = {
        configure(rawNames: string[], rawMaxHz: number) {
          // 0 = 退订；负数 = 不限流（协议里是 max_hz: 0，见 proto/raw.md §2）
          if (rawMaxHz === 0) link?.rawUnsubscribe();
          else link?.rawSubscribe(rawNames, rawMaxHz < 0 ? 0 : rawMaxHz);
        },
        stop() {
          link?.rawUnsubscribe();
        }
      };
    }

    if (rawSource !== null) setRawSource(rawSource);
    // 参数帧走文本控制帧
    paramsSource = {
      requestList: () => void link?.sendControl(encodeParamsList()),
      search: (q: string, limit: number) => void link?.sendControl(encodeParamsSearch(q, limit)),
      // 非查询类指令（目前只有 params.meta-update）直接透传
      sendRaw: (json: string) => void link?.sendControl(json),
      stop: () => {}
    };
    setParamsSource(paramsSource);
    // 写入通道：全部走真链路。没有链路时为 null，面板据此禁用写入并说明原因。
    setMissionTransport(link !== null ? (text: string) => link.sendControl(text) : null);
    setRallyTransport(link !== null ? (text: string) => link.sendControl(text) : null);
    setFenceTransport(link !== null ? (text: string) => link.sendControl(text) : null);
    setConsoleTransport(link !== null ? (text: string) => link.sendControl(text) : null);
    setPassthroughTransport(link !== null ? (text: string) => link.sendControl(text) : null);
    setRosTransport(link !== null ? (text: string) => link.sendControl(text) : null);
    // 视频只依赖页面↔gcsd：同样走主 /ws 的 sendControl，断线重连由同一个 link 句柄承接
    setVideoTransport(link !== null ? (text: string) => link.sendControl(text) : null);
    setSigningTransport(link !== null ? (text: string) => link.sendControl(text) : null);
    setGnssTransport(link !== null ? (text: string) => link.sendControl(text) : null);
    // NMEA 输出只依赖页面↔gcsd：走主 /ws 的 sendControl，断线重连由同一 link 承接
    setNmeaTransport(link !== null ? (text: string) => link.sendControl(text) : null);
    // 天线跟踪器只依赖页面↔gcsd：走主 /ws 的 sendControl
    setTrackerTransport(link !== null ? (text: string) => link.sendControl(text) : null);
    // 日志通道不依赖飞控：只要有连接就能用（回放模式同样可以）
    setLogTransport(link !== null ? (text: string) => link.sendControl(text) : null);
    // 文件管理（列表 / 删除 / 清理 / 重命名）同样只依赖页面 ↔ gcsd
    setFilesTransport(link !== null ? (text: string) => link.sendControl(text) : null);
    // 原生分析作业同样走主 /ws；断线把在途作业标为中断
    setAnalysisTransport(link !== null ? (text: string) => link.sendControl(text) : null);
    setOsdTransport(link !== null ? (text: string) => link.sendControl(text) : null);
    setCommandTransport(link !== null ? (text: string) => link.sendControl(text) : null);
    setParamsTransport(link !== null ? (text: string) => link.sendControl(text) : null);
    // 回放控制帧从 studio/replay.ts 构造，这里只给它一个发送口
    if (link !== null) {
      setReplayTransport((text) => link.sendControl(text));
      // seek 后补一次全量快照：脏字段增量不足以让画面"跳到那一刻"
      setSnapshotRequester(() => link.requestSnapshot());
    }

    // 5 Hz 轮询裸统计对象：不把 20 Hz 遥测塞进响应式
    const poll = window.setInterval(() => {
      ui.rxFps = Math.round(stats.fps);
      ui.seq = stats.seq;
      ui.drop = stats.dropFrames;
      ui.seen = stats.seenCount;
      ui.linkRxBytesPerS = stats.linkRatesKnown ? stats.linkRxBytesPerS : null;
      ui.linkRxFramesPerS = stats.linkRatesKnown ? stats.linkRxFramesPerS : null;
      ui.linkTxBytesPerS = stats.linkRatesKnown ? stats.linkTxBytesPerS : null;
      ui.linkTxFramesPerS = stats.linkRatesKnown ? stats.linkTxFramesPerS : null;
      // replay 的状态是普通对象（高频外推不经过响应式），这里 5 Hz 镜像一次给 UI
      ui.datasource = replay.mode;
      ui.endpoint = replay.endpoint !== '' ? replay.endpoint : ui.endpoint;
      // 任务状态同样是普通对象，5 Hz 镜像（不是高频遥测，不用走 Float32Array）
      ui.missionLocal = missionState.local.length;
      ui.missionRemote = missionState.remote.length;
      ui.missionTouched = missionState.touched;
      ui.missionAvailable = missionState.available;
      // 命令通道的可用性跟着连接与数据源走：放在轮询里最稳（onState 只有状态变化才触发）
      statusStale = ui.link === 'connected' && ui.datasource !== 'replay' && performance.now() - statusAt > 4000;
      setCommandAvailable(ui.link === 'connected' && ui.datasource !== 'replay' && ls.vehicle && !statusStale);
      const run = commandState.inFlight ?? commandState.last;
      if (run && (!run.done || performance.now() - run.sentAt - run.elapsedMs < 6000)) {
        const result = run.error || RESULT_NAMES[run.result] || t('full.full-studio.app.awaitingAck');
        commandNotice =
          (run.label || t('full.full-studio.app.commandFallback', { n: run.command })) +
          ' · ' +
          result +
          (run.done ? ' · ' + run.elapsedMs + ' ms' : '');
        commandError = !!run.error;
      } else {
        commandNotice = '';
      }
      setVideoAvailable(ui.link === 'connected');
      setSigningAvailable(ui.link === 'connected');
      setGnssAvailable(ui.link === 'connected');
      setNmeaAvailable(ui.link === 'connected');
      setTrackerAvailable(ui.link === 'connected');
      setLogAvailable(ui.link === 'connected');
    }, 200);

    const clearHint = window.setInterval(() => {
      if (hint !== '') hint = '';
    }, 4000);

    return () => {
      window.clearInterval(poll);
      window.clearInterval(clearHint);
      document.removeEventListener('visibilitychange', onVoiceVisibility);
      offVoiceTelemetry();
      offVoicePrefs();
      voice.dispose();
      rawSource?.stop();
      setRawSource(null);
      setVideoTransport(null);
      setVideoAvailable(false);
      setSigningTransport(null);
      setSigningAvailable(false);
      setFilesTransport(null);
      setFilesAvailable(false);
      setGnssTransport(null);
      setGnssAvailable(false);
      setNmeaTransport(null);
      setNmeaAvailable(false);
      setTrackerTransport(null);
      setTrackerAvailable(false);
      link?.stop();
    };
  });
</script>

<main class="app">
  <header class="bar" class:flight={currentPresetId === 'flight'} class:collapsed={barHidden}>
    <!-- 品牌统一为 RGCS -->
    <span class="brand" title="RGCS — Rust Ground Control Station">RGCS</span>
    <!-- 中文 / 英文原文切换：英文是"对照官方文档"用的，不是给外国人用的界面翻译 -->
    <button
      class="mini lang"
      title={currentLang() === 'zh' ? t('shell.lang.titleToEn') : t('shell.lang.titleToZh')}
      onclick={onLangClick}
    >
      {currentLang() === 'zh' ? t('shell.lang.zh') : t('shell.lang.en')}
    </button>
    <!-- 一个胶囊说完整条链路：页面 ↔ gcsd ↔ 飞控。hover 看端点 / 心跳秒数 / 上次错误。 -->
    <span class="pill" role="status" data-tone={pillTone} title={linkTip}>{pillText}</span>
    {#if currentPresetId === 'flight'}
      <FlightStatus live={ui.link === 'connected' && ui.datasource !== 'replay' && ls.vehicle && !statusStale} />
    {:else}
      {#if ui.link === 'connected' && !statusStale && ls.phase === 'connected' && ui.datasource !== 'replay'}
        <span class="heartbeat" class:late={!ls.vehicle} title={t('shell.heartbeat.title')}>
          {t('shell.heartbeat.label', { age: ls.hbAge === null ? '—' : ls.hbAge.toFixed(1) + ' s' })}
        </span>
      {/if}
      <!-- 最近 1 秒的真实 MAVLink 上下行：流量含帧头/CRC（KB/s=1024 字节）与发帧频率。
         旧的页面 fps/seq/丢帧/字段已收进 title 悬停详情与「消息流速率」面板。 -->
      <span class="kv tele flow" title={trafficTitle}>
        <span class="flowline">
          {t('shell.traffic.down')} <b>{kbPerSecond(linkTrafficLive ? ui.linkRxBytesPerS : null)}</b> KB/s ·
          <b>{framesPerSecond(linkTrafficLive ? ui.linkRxFramesPerS : null)}</b>
          {t('shell.traffic.framesPerSec')}
        </span>
        <span class="flowline">
          {t('shell.traffic.up')} <b>{kbPerSecond(linkTrafficLive ? ui.linkTxBytesPerS : null)}</b> KB/s ·
          <b>{framesPerSecond(linkTrafficLive ? ui.linkTxFramesPerS : null)}</b>
          {t('shell.traffic.framesPerSec')}
        </span>
      </span>
      {#if ui.missionAvailable || ui.missionLocal > 0 || ui.missionRemote > 0}
        <span class="kv mission" class:dirty={ui.missionTouched}>
          <b>{t('shell.mission.label')}</b>
          {t('shell.mission.local')}
          {ui.missionLocal} / {t('shell.mission.remote')}
          {ui.missionRemote}
          {#if ui.missionTouched}<span class="dim">{t('shell.mission.unsent')}</span>{/if}
        </span>
      {/if}
      <!-- 「数据源」= gcsd 到飞控那条链路：连没连上、连在哪、心跳多久没来、上次为什么失败。 -->
      <span
        class="kv src"
        class:replay={ui.datasource === 'replay'}
        class:noheart={ui.datasource !== 'replay' && ls.phase === 'connected' && !ls.vehicle}
      >
        <b>{t('shell.source.label')}</b>
        {#if ui.datasource === 'replay'}
          replay
        {:else if ls.phase === 'connected'}
          live{ls.vehicle ? '' : ' · ' + t('shell.source.noHeartbeat')}{#if ls.endpoint}<span class="dim">
              ({ls.endpoint})
            </span>{/if}
        {:else}
          <!-- 这里原本有一支「合成源（无飞控，测试夹具）」：有帧在推但链路是 idle 时显示。
             合成源已删除，那一支现在只会在链路刚断、缓冲里还有帧的瞬间误报，去掉。 -->
          {phaseLabel[ls.phase]}{#if ls.endpoint}<span class="dim">({ls.endpoint})</span>{/if}
        {/if}
      </span>
    {/if}
    {#if ui.datasource !== 'replay'}
      <span class="kv conn">
        <button
          class="mini"
          class:on={linkOpen}
          aria-expanded={linkOpen}
          title={t('shell.link.openTitle')}
          onclick={() => (linkOpen = !linkOpen)}
        >
          {t('shell.link.open')}
        </button>
        {#if currentPresetId !== 'flight' && linkAction !== null}
          <button
            class="mini danger"
            title={linkActionKindValue === 'disconnect' ? t('shell.link.disconnectTitle') : t('shell.link.stopTitle')}
            onclick={disconnectLink}
          >
            {linkAction}
          </button>
        {/if}
        {#if linkNote}<span class="dim">{linkNote}</span>{/if}
      </span>
    {/if}
    {#if linkOpen}
      <!-- 点弹窗外部任意处关闭（遮罩在弹窗下面；不再只能点「连接」按钮切换） -->
      <div class="linkpop-mask" aria-hidden="true" onclick={() => (linkOpen = false)}></div>
      <div class="linkpop" role="dialog" aria-label={t('connection.title')}>
        <div class="lph">
          <b>{t('connection.title')}</b>
          <span class="st" data-tone={phaseColor}>{phaseText}</span>
          {#if linkAction !== null}
            <button class="mini danger" onclick={disconnectLink}>{linkAction}</button>
          {/if}
          <button
            class="linkx"
            title={t('connection.closeTitle')}
            aria-label={t('connection.closeAria')}
            onclick={() => (linkOpen = false)}
          >
            ×
          </button>
        </div>

        <!-- 当前状态：这是从后端实测来的，不是前端猜的 -->
        <div class="lrow">
          <span class="lk">{t('connection.row.endpoint')}</span>
          <code class="lend">{ls.endpoint || '—'}</code>
        </div>
        {#if ls.lastOk !== '' && (ls.phase !== 'connected' || ls.lastOk !== ls.endpoint)}
          <div class="lrow">
            <span class="lk">{t('connection.row.lastOk')}</span>
            <code class="lend">{ls.lastOk}</code>
          </div>
        {/if}
        {#if ls.source !== ''}
          <div class="lrow">
            <span class="lk">{t('connection.row.source')}</span>
            <span class="lv">{ls.source === 'auto' ? t('connection.source.auto') : t('connection.source.manual')}</span>
          </div>
        {/if}
        {#if ls.phase === 'connecting' && ls.source === 'auto'}
          <div class="lrow">
            <span class="lk">{t('connection.row.probe')}</span>
            <span class="lv">{probeText !== '' ? probeText : t('connection.probe.enumerating')}</span>
          </div>
        {/if}
        {#if ls.phase === 'disconnected'}
          <div class="lrow">
            <span class="lk">{t('connection.row.retry')}</span>
            <span class="lv">{retryCountdown !== '' ? retryCountdown : t('connection.waitingRetry')}</span>
          </div>
        {/if}
        <div class="lrow">
          <span class="lk">{t('connection.row.retryInterval')}</span>
          <span class="lv">{retryHint}</span>
        </div>
        {#if ls.phase === 'connected' && !ls.vehicle && ls.endpoint.startsWith('serial:')}
          <div class="fnote">{t('connection.serialNoHeartbeat')}</div>
        {/if}
        <div class="lrow">
          <span class="lk">{t('connection.row.heartbeat')}</span>
          <span class="lv" class:warn={ls.phase === 'connected' && !ls.vehicle}>
            {ls.hbAge === null ? t('connection.hbNone') : t('connection.hbAgo', { age: ls.hbAge.toFixed(1) })}
          </span>
        </div>
        {#if currentPresetId === 'flight'}
          <div class="lrow" title={trafficTitle}>
            <span class="lk">{t('connection.row.down')}</span>
            <span class="lv">
              {kbPerSecond(linkTrafficLive ? ui.linkRxBytesPerS : null)} KB/s · {framesPerSecond(
                linkTrafficLive ? ui.linkRxFramesPerS : null
              )}
              {t('shell.traffic.framesPerSec')}
            </span>
          </div>
          <div class="lrow" title={trafficTitle}>
            <span class="lk">{t('connection.row.up')}</span>
            <span class="lv">
              {kbPerSecond(linkTrafficLive ? ui.linkTxBytesPerS : null)} KB/s · {framesPerSecond(
                linkTrafficLive ? ui.linkTxFramesPerS : null
              )}
              {t('shell.traffic.framesPerSec')}
            </span>
          </div>
        {/if}
        {#if linkError !== ''}
          <div class="lerr">{linkError}</div>
        {/if}

        <div class="lpsep">{t('connection.auto.title')}</div>
        <button class="mini wide" onclick={autoConnect}>{t('connection.auto.button')}</button>
        <div class="fnote">
          {#if ls.candidates.length > 0}
            <!-- 后端本轮 auto 目标实际要试的候选端点（按优先级扁平）：界面不再自己读 /settings -->
            {t('connection.auto.candidatesBefore', { n: ls.candidates.length })}<code class="cand">
              {candidateText}
            </code>{t('connection.auto.candidatesAfter')}
          {:else}
            {t('connection.auto.defaults')}
          {/if}
          {t('connection.auto.explain')}
          <button class="lnk" onclick={() => window.dispatchEvent(new CustomEvent('rgcs:openSettings'))}>
            {ls.candidates.length > 0 ? t('connection.auto.edit') : t('connection.auto.custom')}
          </button>
        </div>

        {#if ls.recent.length > 0}
          <div class="lpsep">{t('connection.recent.title')}</div>
          {#each ls.recent as s (s)}
            <div class="lprow" class:iscur={ls.endpoint === s}>
              <button class="lp" onclick={() => switchLink(s)}>
                <span>{s}</span>
              </button>
            </div>
          {/each}
        {/if}

        <div class="lpsep">{t('connection.manual.title')}</div>
        <div class="form">
          <label class="frow2">
            <span>{t('connection.manual.kind')}</span>
            <select class="lpin" bind:value={formKind}>
              <option value="serial">{t('connection.kind.serial')}</option>
              <option value="btspp">{t('connection.kind.btspp')}</option>
              <option value="btle">{t('connection.kind.btle')}</option>
              <option value="tcp">{t('connection.kind.tcp')}</option>
              <option value="udpin">{t('connection.kind.udpin')}</option>
              <option value="udpout">{t('connection.kind.udpout')}</option>
            </select>
          </label>

          {#if formKind === 'serial'}
            <label class="frow2">
              <span>{t('connection.manual.port')}</span>
              <select class="lpin" bind:value={formPort} onfocus={refreshSerialPorts} onclick={refreshSerialPorts}>
                {#if !serialPorts.some((p) => p.name === formPort)}
                  <option value={formPort}>{formPort}</option>
                {/if}
                {#if serialPorts.some((p) => p.kind === 'usb')}
                  <optgroup label="USB">
                    {#each serialPorts.filter((p) => p.kind === 'usb') as sp (sp.name)}
                      <option value={sp.name}>{sp.name}{sp.desc ? ' · ' + sp.desc : ''}</option>
                    {/each}
                  </optgroup>
                {/if}
                {#if serialPorts.some((p) => p.kind !== 'usb' && p.kind !== 'bluetooth')}
                  <optgroup label={t('connection.manual.other')}>
                    {#each serialPorts.filter((p) => p.kind !== 'usb' && p.kind !== 'bluetooth') as sp (sp.name)}
                      <option value={sp.name}>{sp.name}{sp.desc ? ' · ' + sp.desc : ''}</option>
                    {/each}
                  </optgroup>
                {/if}
              </select>
            </label>
            <label class="frow2">
              <span>{t('connection.manual.baud')}</span>
              <select class="lpin" bind:value={formBaud}>
                {#each BAUD_RATES as b (b)}
                  <option value={b}>{b}</option>
                {/each}
              </select>
            </label>
          {:else if formKind === 'btspp'}
            <label class="frow2">
              <span>{t('connection.manual.btPort')}</span>
              <select class="lpin" bind:value={formPort} onfocus={refreshSerialPorts} onclick={refreshSerialPorts}>
                {#if btSppPorts.length === 0}
                  <option value={formPort}>{t('connection.manual.noBtPort', { port: formPort })}</option>
                {/if}
                {#each btSppPorts as sp (sp.name)}
                  <option value={sp.name}>{sp.name}</option>
                {/each}
              </select>
            </label>
            <label class="frow2">
              <span>{t('connection.manual.baud')}</span>
              <select class="lpin" bind:value={formBaud}>
                {#each BAUD_RATES as b (b)}
                  <option value={b}>{b}</option>
                {/each}
              </select>
            </label>
            <div class="fnote">{t('connection.manual.btSppNote')}</div>
          {:else if formKind === 'btle'}
            <label class="frow2">
              <span>{t('connection.manual.device')}</span>
              <input
                class="lpin"
                list="btdevices"
                bind:value={formBt}
                placeholder={t('connection.manual.btPlaceholder')}
              />
            </label>
            <datalist id="btdevices">
              {#each btDevices as d (d.addr)}
                <option value={d.name}>{d.name} · {d.addr} · {d.rssi} dBm</option>
              {/each}
            </datalist>
            <div class="frow2">
              <span></span>
              <button class="mini wide" onclick={scanBt} disabled={btScanning}>
                {btScanning ? t('connection.manual.bleScanning') : t('connection.manual.bleScan')}
              </button>
            </div>
            <div class="fnote">{t('connection.manual.bleNote')}</div>
          {:else if formKind === 'udpin'}
            <label class="frow2">
              <span>{t('connection.manual.netPort')}</span>
              <input class="lpin" type="number" bind:value={formNetPort} />
            </label>
            <div class="fnote">{t('connection.manual.udpInNote')}</div>
          {:else}
            <label class="frow2">
              <span>{t('connection.manual.host')}</span>
              <input class="lpin" bind:value={formHost} />
            </label>
            <label class="frow2">
              <span>{t('connection.manual.netPort')}</span>
              <input class="lpin" type="number" bind:value={formNetPort} />
            </label>
          {/if}

          <div class="frow2">
            <span>{t('connection.manual.willConnect')}</span>
            <code class="fout">{formSource || '—'}</code>
          </div>
          <div class="frow2">
            <span></span>
            <button class="mini wide" onclick={() => switchLink(formSource)} disabled={formSource === ''}>
              {ls.phase === 'connected' ? t('connection.manual.switchTo') : t('connection.manual.connect')}
            </button>
          </div>
        </div>
        <div class="lpn">{t('connection.footerNote')}</div>
      </div>
    {/if}
    {#if ui.server}
      <span class="kv dim">{ui.server}{ui.proto ? ' · proto ' + ui.proto : ''}</span>
    {/if}
    {#if ui.vehicle !== null}
      <!-- 飞控身份：固件名 + 版本 + uid。hover 给出硬件编号与内部版本号。 -->
      <span class="kv vehicle" title={vehicleTip(ui.vehicle)}>
        {ui.vehicle.label}
      </span>
    {/if}

    <span class="kv dim edition" title={t('shell.edition.title')}>
      {currentLang() === 'en' ? EDITION_ENGLISH : EDITION_NAME}
    </span>

    <span class="grow"></span>

    {#if currentPresetId}
      <button
        class="star-layout"
        title={t('shell.layout.starTitle')}
        aria-pressed={favorites.includes(currentPresetId)}
        onclick={toggleFavorite}
      >
        {favorites.includes(currentPresetId) ? '★' : '☆'}
      </button>
    {/if}
    <label class="kv">
      <b>{t('shell.layout.label')}</b>
      <!--
        自绘下拉（studio/Picker.svelte）：原生 <select> 在 Android WebView 里
        弹的是系统列表，字体比界面大一圈、配色也不跟页面走。
        17 套预设仍然按"我现在要干什么"分组（组名就是 optgroup 的位置）。
      -->
      <select
        class="sel"
        title={t('shell.layout.selectTitle')}
        value={PRESETS.find((p) => p.id === currentPresetId)?.id ?? ''}
        onchange={(e) => applyPreset((e.currentTarget as HTMLSelectElement).value)}
      >
        {#if !PRESETS.some((p) => p.id === currentPresetId)}
          <!-- 自定义布局：不给这一项的话，下拉会显示第一个预设，看起来像"切回飞行了" -->
          <option value="">{t('shell.layout.custom', { name: layoutTitle })}</option>
        {/if}
        <!-- 17 套预设平铺在一个下拉里没人找得到，按"我现在要干什么"分组 -->
        {#each shortcuts as group (group.label)}
          {#if group.ids.length}
            <optgroup label={group.label}>
              {#each group.ids as id (id)}
                <option value={id}>{pName(presetById(id))}</option>
              {/each}
            </optgroup>
          {/if}
        {/each}
        {#each PRESET_GROUPS as g (g)}
          {@const items = presetsInGroup(g).filter((p) => !favorites.includes(p.id) && !recent.includes(p.id))}
          {#if items.length > 0}
            <optgroup label={pGroup(g)}>
              {#each items as p (p.id)}
                <option value={p.id} title={pSummary(p)}>{pName(p)}</option>
              {/each}
            </optgroup>
          {/if}
        {/each}
      </select>
    </label>
    <span
      class="kv name"
      title={layoutSource === 'url'
        ? t('shell.layout.sourceUrl')
        : layoutSource === 'storage'
          ? t('shell.layout.sourceStorage')
          : t('shell.layout.sourcePreset')}
    >
      {layoutTitle}{layoutSource === 'url' ? ' ⧉' : ''}
    </span>
    <button
      class="btn editbtn"
      class:on={editing}
      onclick={() => {
        editing = !editing;
        // 编辑要能看到整棵树（拆分 / 关闭别的格子），所以进编辑先退出单格
        if (editing && singleView) {
          singleView = false;
          saveSingleView();
        }
      }}
    >
      {editing ? t('shell.layout.editing') : t('shell.layout.edit')}
    </button>
    <button class="btn wide-only" onclick={exportLayout}>{t('shell.layout.export')}</button>
    <label class="btn wide-only">
      {t('shell.layout.import')}
      <input
        type="file"
        accept="application/json,.json"
        style="display:none"
        onchange={(e) => {
          const f = (e.currentTarget as HTMLInputElement).files?.[0];
          if (f) importLayout(f);
          (e.currentTarget as HTMLInputElement).value = '';
        }}
      />
    </label>
    <button class="btn wide-only" onclick={copyShareLink}>{t('shell.layout.share')}</button>
    <button class="btn wide-only" onclick={resetLayout}>{t('shell.layout.reset')}</button>

    <!--
      「⋯」：手机上顶栏只有一行，次要项必须收起来，否则 flex-wrap 会折成三行，
      把一屏概览的可用高度吃掉 80 px —— 正好是两块面板。
    -->
    <!--
      顶栏开关：▴ 收起 / 页签条上的 ▾ 展开。
      做成**顶栏上就有的按钮**而不是只藏在「⋯」里 —— 它是飞行中会反复切的开关，
      藏进菜单等于每次要点两下再等一个浮层。
    -->
    <button
      class="btn collapse"
      title={t('shell.layout.collapseTitle')}
      aria-label={t('shell.layout.collapseAria')}
      onclick={() => setBarHidden(true)}
    >
      ▴
    </button>
    <button
      class="btn more"
      class:on={moreOpen}
      title={moreOpen ? t('shell.layout.moreClose') : t('shell.layout.moreTitle')}
      onclick={() => (moreOpen = !moreOpen)}
    >
      {moreOpen ? '×' : '⋯'}
    </button>

    {#if moreOpen}
      <div class="morepop">
        <div class="lpsep">{t('shell.more.topbarTitle')}</div>
        <button
          class="mini wide"
          class:on={barHidden}
          onclick={() => {
            setBarHidden(!barHidden);
            moreOpen = false;
          }}
        >
          {barHidden ? t('shell.more.expandTopbar') : t('shell.more.collapseTopbar')}
        </button>

        <div class="lpsep">{t('shell.more.viewTitle')}</div>
        <button
          class="mini wide"
          class:on={singleView}
          onclick={() => {
            singleView = true;
            saveSingleView();
          }}
        >
          {t('shell.more.singleView')}
        </button>
        <button
          class="mini wide"
          class:on={!singleView}
          onclick={() => {
            singleView = false;
            saveSingleView();
          }}
        >
          {t('shell.more.gridView')}
        </button>
        {#if !singleView}
          <button
            class="mini wide"
            class:on={!fitMode}
            onclick={() => {
              fitMode = !fitMode;
              saveFitMode();
            }}
          >
            {fitMode ? t('shell.more.fitToScroll') : t('shell.more.scrollToFit')}
          </button>
        {/if}
        <div class="fnote">{t('shell.more.viewNote')}</div>

        <div class="lpsep">{t('shell.more.layoutTitle')}</div>
        <button
          class="mini wide"
          class:on={editing}
          onclick={() => {
            editing = !editing;
            moreOpen = false;
          }}
        >
          {editing ? t('shell.more.editDone') : t('shell.more.editLayout')}
        </button>
        <div class="mrow">
          <button
            class="mini"
            onclick={() => {
              exportLayout();
              moreOpen = false;
            }}
          >
            {t('shell.layout.export')}
          </button>
          <button
            class="mini"
            onclick={() => {
              copyShareLink();
              moreOpen = false;
            }}
          >
            {t('shell.more.shareLink')}
          </button>
          <button
            class="mini"
            onclick={() => {
              resetLayout();
              moreOpen = false;
            }}
          >
            {t('shell.more.resetPage')}
          </button>
          <label class="mini filebtn">
            {t('shell.layout.import')}
            <input
              type="file"
              accept="application/json,.json"
              style="display:none"
              onchange={(e) => {
                const f = (e.currentTarget as HTMLInputElement).files?.[0];
                if (f) importLayout(f);
                (e.currentTarget as HTMLInputElement).value = '';
              }}
            />
          </label>
        </div>
        <div class="fnote">{t('shell.more.layoutNote')}</div>

        <div class="lpsep">{t('shell.more.trafficTitle')}</div>
        <div class="mrows">
          <span>
            <b>{t('shell.traffic.down')}</b>
            {kbPerSecond(linkTrafficLive ? ui.linkRxBytesPerS : null)} KB/s ·
            <b>{framesPerSecond(linkTrafficLive ? ui.linkRxFramesPerS : null)}</b>
            {t('shell.traffic.framesPerSec')}
          </span>
          <span>
            <b>{t('shell.traffic.up')}</b>
            {kbPerSecond(linkTrafficLive ? ui.linkTxBytesPerS : null)} KB/s ·
            <b>{framesPerSecond(linkTrafficLive ? ui.linkTxFramesPerS : null)}</b>
            {t('shell.traffic.framesPerSec')}
          </span>
        </div>
        <div class="lpsep">{t('shell.more.diagTitle')}</div>
        <div class="mrows">
          <span><b>{t('shell.more.pageRefresh')}</b> {ui.rxFps} {t('shell.more.perSecond')}</span>
          <span><b>{t('shell.more.seq')}</b> {ui.seq < 0 ? '—' : ui.seq}</span>
          <span class:danger={ui.drop > 0}><b>{t('shell.more.drop')}</b> {ui.drop}</span>
          <span><b>{t('shell.more.seen')}</b> {ui.seen}</span>
          <span>
            <b>{t('shell.mission.label')}</b>
            {t('shell.mission.local')}
            {ui.missionLocal} / {t('shell.mission.remote')}
            {ui.missionRemote}{ui.missionTouched ? ' ' + t('shell.mission.unsent') : ''}
          </span>
          <span>
            <b>{t('shell.source.label')}</b>
            {ui.datasource === 'replay' ? 'replay' : ui.endpoint || phaseLabel[ls.phase]}
          </span>
        </div>
      </div>
    {/if}
  </header>

  {#if hint !== ''}
    <div class="hint">{hint}</div>
  {/if}

  <!--
    面板页签：单格视图下切换"这一屏看哪一块"。
    做成页签而不是下拉：地勤/飞手是边看边换，一次点击 vs 两次点击 + 一个展开动画。
  -->
  <div class="toolstrip">
    {#if barHidden || (singleView && panelList.length > 1)}
      <nav class="ptabs" aria-label={t('shell.tabs.aria')}>
        {#if barHidden}
          <!-- 顶栏收起时，唤回的入口就是这条页签条的第一个格子（26 px 内解决） -->
          <button
            class="ptab restore"
            title={t('shell.tabs.expandTopbar')}
            aria-label={t('shell.tabs.expandAria')}
            onclick={() => setBarHidden(false)}
          >
            ▼
          </button>
        {/if}
        {#if singleView && panelList.length > 1}
          {#each panelList as p (p.id)}
            <button class="ptab" class:on={p.id === activePanelId} title={p.title} onclick={() => (activeId = p.id)}>
              {p.title.replace(/\uFF08.*?\uFF09|\(.*?\)|\s*\/.*$/, '').trim() || p.title}
            </button>
          {/each}
          <span class="grow"></span>
          <span class="pcount">{panelList.findIndex((p) => p.id === activePanelId) + 1}/{panelList.length}</span>
          <!-- 面板标题栏在单格视图里被省掉了，「看全部」这个动作落到页签条右端 -->
          <button
            class="ptab all"
            title={t('shell.tabs.gridTitle')}
            onclick={() => {
              singleView = false;
              saveSingleView();
            }}
          >
            ⊞
          </button>
        {:else}
          <span class="grow"></span>
          <button
            class="ptab all"
            title={t('shell.tabs.singleTitle')}
            onclick={() => {
              singleView = true;
              saveSingleView();
            }}
          >
            ▣
          </button>
        {/if}
      </nav>
    {:else}
      <span class="strip-name">{layoutTitle}</span>
    {/if}
    <div class="utilities">
      {#if HAS_AI_DOCK}<AiDock />{/if}
      <SettingsDock />
    </div>
  </div>

  {#if commandNotice}
    <div class="command-notice" class:failed={commandError} role="status">{commandNotice}</div>
  {/if}
  <div class="workspace" class:fit={singleView || fitMode}>
    <Layout node={layout.root} {editing} {actions} fit={singleView || fitMode} expandedId={activePanelId} />
  </div>

  <!-- 时间轴只在确认是回放源时出现；live 模式下隐藏（proto/replay.md 头）。 -->
  {#if ui.datasource === 'replay'}
    <Timeline />
  {/if}
</main>

<style>
  /*
   * 高度用 100% **链**（html → body → #app → .app），不用 100dvh。
   *
   * 踩过：`.app { height: 100dvh }` 在 WebView2 的 ZoomFactor 下不自洽 ——
   * dvh 取的是**未随缩放变化**的视口高度，于是 125% 缩放时 .app 比可见区域高出
   * 约 25%，整页冒出滚动条，底部那排东西要滚才能看见。
   * 百分比链只认「父容器多高」，跟缩放因子无关；再配合 overflow: hidden，
   * 页面永远铺满一屏，需要滚的地方由面板自己滚。
   */
  :global(html),
  :global(body),
  :global(#app) {
    height: 100%;
    overflow: hidden;
  }
  :global(html) {
    -webkit-text-size-adjust: 100%;
  }
  :global(body) {
    margin: 0;
    background: #080d12;
    color: #c9d7e2;
    font-family:
      Inter,
      'Segoe UI',
      system-ui,
      -apple-system,
      sans-serif;
    touch-action: manipulation;
    overscroll-behavior: none;
  }
  :global(*) {
    box-sizing: border-box;
  }

  .app {
    display: flex;
    flex-direction: column;
    height: 100%;
    min-height: 0;
    overflow: hidden;
  }

  /* ---- 连接管理浮层 ---- */
  .mini {
    padding: 2px 8px;
    background: #16222e;
    color: #cfe3f5;
    border: 1px solid #24303d;
    border-radius: 3px;
    font-size: 11px;
    cursor: pointer;
  }
  .mini:hover {
    background: #1d2c3a;
  }

  /* 点弹窗外部关闭的透明遮罩（在弹窗下面、其余界面上面） */
  .linkpop-mask {
    position: fixed;
    inset: 0;
    z-index: 299;
    background: transparent;
  }
  /* 同上：顶栏会 overflow-x 横滑，absolute 浮层会被裁掉，一律 fixed */
  /* 高度必须夹在视口内并可滚动：连接面板内容很长（候选/最近使用/手动表单），
     以前没有 max-height/overflow，在窄屏或小窗口里底部会被直接裁掉（用户报障）。 */
  .linkpop {
    position: fixed;
    top: 38px;
    left: 50%;
    transform: translateX(-50%);
    z-index: 300;
    width: min(360px, calc(100vw - 16px));
    max-height: calc(100vh - 48px);
    max-height: calc(100dvh - 48px);
    overflow-y: auto;
    overscroll-behavior: contain;
    -webkit-overflow-scrolling: touch;
    box-sizing: border-box;
    padding: 8px;
    background: #0e1620;
    border: 1px solid #24303d;
    border-radius: 5px;
    box-shadow: 0 8px 24px #0008;
    display: flex;
    flex-direction: column;
    gap: 4px;
  }
  /* 右上角关闭按钮（×）：与遮罩点击、Esc 等效 */
  .linkx {
    margin-left: auto;
    flex: 0 0 auto;
    width: 22px;
    height: 22px;
    display: inline-flex;
    align-items: center;
    justify-content: center;
    background: #121c26;
    color: #8aa4bb;
    border: 1px solid #1d2a36;
    border-radius: 3px;
    font-size: 15px;
    line-height: 1;
    cursor: pointer;
    padding: 0;
  }
  .linkx:hover {
    background: #1d2c3a;
    color: #e6f0fa;
  }
  .lph {
    display: flex;
    align-items: center;
    gap: 8px;
  }

  .form {
    display: flex;
    flex-direction: column;
    gap: 4px;
    padding: 2px 0 4px;
  }
  .frow2 {
    display: grid;
    grid-template-columns: 4.2rem 1fr;
    align-items: center;
    gap: 6px;
  }
  .frow2 > span {
    color: #5d7486;
    font-size: 10px;
  }
  .fout {
    font-family: ui-monospace, monospace;
    font-size: 10px;
    color: #8ee9b0;
    background: #0a1218;
    border: 1px solid #16222d;
    border-radius: 3px;
    padding: 2px 5px;
    overflow: hidden;
    text-overflow: ellipsis;
  }
  /* 候选表：等宽 + 可换行，几条端点排成一行读得出来 */
  .cand {
    font-family: ui-monospace, monospace;
    font-size: 10px;
    color: #cfe3f5;
    word-break: break-all;
  }
  .lnk {
    background: none;
    border: none;
    padding: 0;
    margin-left: 4px;
    color: #5aa9e6;
    font: inherit;
    font-size: 10px;
    cursor: pointer;
    text-decoration: underline dotted;
  }
  .fnote {
    font-size: 9px;
    color: #5d7486;
    line-height: 1.5;
    padding-left: 4.2rem;
  }
  .fnote code {
    color: #9ab8d4;
  }
  .mini.wide {
    width: 100%;
  }
  .lpsep {
    font-size: 10px;
    color: #5d7486;
    margin: 6px 0 2px;
    padding-top: 5px;
    border-top: 1px solid #16222d;
  }
  .lprow.iscur .lp {
    border-color: #1f6b43;
    background: #0e1f17;
  }
  .lprow.iscur .lp::before {
    content: '● ';
    color: #35d07f;
  }
  .lph {
    font-size: 11px;
    color: #8aa4bb;
    padding: 2px 4px 6px;
  }
  .lp {
    display: flex;
    justify-content: space-between;
    gap: 8px;
    padding: 5px 8px;
    background: #121c26;
    color: #cfe3f5;
    border: 1px solid #1d2a36;
    border-radius: 3px;
    font-size: 11px;
    cursor: pointer;
    text-align: left;
  }
  .lp:hover {
    background: #182838;
    border-color: #2b3d4f;
  }
  .lprow {
    display: flex;
    gap: 4px;
    margin-top: 4px;
  }
  .lpin {
    flex: 1;
    padding: 4px 6px;
    background: #0a1218;
    color: #cfe3f5;
    border: 1px solid #24303d;
    border-radius: 3px;
    font-size: 11px;
  }
  .lpn {
    font-size: 10px;
    color: #6c8399;
    padding: 6px 4px 2px;
    line-height: 1.45;
  }
  .lpn :global(code) {
    color: #9ab8d4;
  }

  /* ---- 链路状态的四档配色 ----
     绿 = 连着且有心跳，黄 = 连着但飞控不说话，蓝 = 正在连，灰 = 没连。
     顶部胶囊和浮层标题共用一套 data-tone，免得两处颜色说法不一致。 ---- */
  .pill[data-tone='ok'],
  .st[data-tone='ok'] {
    color: #35d07f;
    border-color: #1f6b43;
  }
  .pill[data-tone='warn'],
  .st[data-tone='warn'] {
    color: #f0b429;
    border-color: #6b5320;
  }
  .pill[data-tone='wait'],
  .st[data-tone='wait'] {
    color: #4aa3ff;
    border-color: #1f4a6b;
  }
  .pill[data-tone='off'],
  .st[data-tone='off'] {
    color: #7b8fa1;
  }
  .st {
    margin-left: auto;
    font-size: 10px;
    padding: 1px 6px;
    border: 1px solid #24303d;
    border-radius: 3px;
  }
  .lrow {
    display: grid;
    grid-template-columns: 3rem 1fr;
    gap: 6px;
    align-items: baseline;
    font-size: 11px;
  }
  .lk {
    color: #5d7486;
    font-size: 10px;
  }
  .lend {
    font-size: 10px;
    color: #8ee9b0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .lv {
    color: #cfe3f5;
  }
  .lv.warn {
    color: #f0b429;
  }
  .lerr {
    font-size: 10px;
    line-height: 1.5;
    color: #ff9b9b;
    background: #1d1013;
    border: 1px solid #4a2128;
    border-radius: 3px;
    padding: 4px 6px;
  }
  .mini.danger {
    color: #ffc9c9;
    border-color: #4a2128;
    background: #1d1013;
  }
  .mini.danger:hover {
    background: #2a1519;
  }
  .mini.on {
    border-color: #1f6b43;
    color: #8ee9b0;
  }
  .src.noheart {
    color: #f0b429;
  }

  .bar.collapsed {
    display: none;
  }
  .ptab.restore {
    color: #9db2c4;
    background: #101d28;
  }
  .bar {
    position: relative;
    display: flex;
    flex-wrap: nowrap;
    overflow-x: auto;
    scrollbar-width: thin;
    gap: 7px 10px;
    align-items: center;
    padding: calc(7px + env(safe-area-inset-top)) 14px 7px;
    border-bottom: 1px solid #203040;
    background: linear-gradient(180deg, #111b26 0%, #0c141d 100%);
    box-shadow: 0 5px 18px #0003;
    font-size: 12px;
    flex: 0 0 auto;
  }
  .brand {
    font-weight: 700;
    color: #70e2a0;
    letter-spacing: 0.12em;
    font-size: 13px;
  }
  .bar.flight {
    gap: 6px;
    padding: calc(3px + env(safe-area-inset-top)) 8px 3px;
  }
  .bar.flight :global(.fsel-btn.sel) {
    min-width: 116px;
    min-height: 28px;
  }
  .grow {
    flex: 1 1 auto;
  }
  .vehicle {
    color: #8ee9b0;
    cursor: help;
  }
  .kv {
    color: #a7b8c7;
    white-space: nowrap;
    display: inline-flex;
    align-items: center;
    gap: 4px;
  }
  .kv b {
    color: #5d7486;
    font-weight: 600;
  }
  .kv.dim {
    color: #718495;
  }
  .kv.mission.dirty {
    color: #ffb020;
  }
  .kv.src.replay {
    color: #4aa3ff;
  }
  .kv.src.replay b {
    color: #2f6f9f;
  }
  .star-layout {
    background: transparent;
    border: 0;
    color: #acc3d4;
    font-size: 18px;
    padding: 2px;
    cursor: pointer;
  }
  .star-layout[aria-pressed='true'] {
    color: #ffca65;
  }
  .kv.name {
    color: #35d07f;
  }
  /* 链路流量 HUD：下行/上行固定两行，方向一眼分清；数字用等宽 + 等宽数字防抖。 */
  .kv.tele.flow {
    flex-direction: column;
    align-items: flex-start;
    gap: 0;
    line-height: 1.35;
    font-size: 11px;
    font-family: ui-monospace, SFMono-Regular, Menlo, Consolas, monospace;
    font-variant-numeric: tabular-nums;
  }
  .kv.flow .flowline {
    white-space: nowrap;
  }
  .kv.flow b {
    color: #c9d7e2;
    font-weight: 600;
  }

  .pill {
    padding: 4px 11px;
    border-radius: 999px;
    border: 1px solid #23404f;
    font-size: 11.5px;
    line-height: 1.5;
    letter-spacing: 0.01em;
  }
  /* 胶囊只有 data-tone 一种着色来源（见下方 [data-tone] 组），
     这里不再按 data-state 分支：两套配色迟早会不一致。 */

  .btn {
    font: inherit;
    font-size: 12px;
    color: #b3c2ce;
    background: #14212d;
    border: 1px solid #2a3b4c;
    border-radius: 7px;
    padding: 5px 11px;
    min-height: 32px;
    cursor: pointer;
    white-space: nowrap;
    transition:
      color 120ms ease,
      border-color 120ms ease,
      background 120ms ease;
  }
  .btn:hover {
    color: #8be9b0;
    border-color: #4c9d70;
    background: #182b37;
  }
  .btn.on {
    color: #06090d;
    background: #35d07f;
    border-color: #35d07f;
  }
  :global(button:focus-visible),
  :global(select:focus-visible),
  :global(input:focus-visible) {
    outline: 2px solid #62d894;
    outline-offset: 2px;
  }

  /* ---- 顶栏「⋯」与浮层 ---- */
  .btn.more,
  .btn.collapse {
    min-width: 34px;
    min-height: 30px;
    padding: 0 8px;
    font-size: 13px;
    line-height: 1;
  }
  /*
    **fixed 而不是 absolute**：横屏媒体查询给 .bar 加了 overflow-x: auto（一行放不下时横滑），
    而 overflow 非 visible 的容器会把 absolute 子元素裁掉 —— 表现就是"点 ⋯ 什么都不出来"。
    fixed 定位不受容器裁剪，位置按视口算（顶栏 33 px，所以 top: 38）。
  */
  .morepop {
    position: fixed;
    /* 上沿贴顶栏、下沿贴屏幕底：这一屏只有 375 px 高，
       限定 72dvh 会让内容滚到看不见开头，用户以为"点了没东西" */
    top: 38px;
    bottom: 8px;
    right: 8px;
    z-index: 300;
    width: min(380px, calc(100vw - 16px));
    overflow-y: auto;
    padding: 8px;
    background: #111c27;
    border: 1px solid #304456;
    border-radius: 12px;
    box-shadow: 0 18px 48px #0009;
    display: flex;
    flex-direction: column;
    gap: 4px;
  }
  .mrow {
    display: flex;
    flex-wrap: wrap;
    gap: 6px;
  }
  .mrows {
    display: grid;
    grid-template-columns: 1fr 1fr;
    gap: 3px 8px;
    font-size: 11px;
    color: #8ea4b5;
  }
  .mrows b {
    color: #5d7486;
    font-weight: 600;
    margin-right: 4px;
  }
  .mrows .danger {
    color: #ffb020;
  }
  .filebtn {
    display: inline-flex;
    align-items: center;
    cursor: pointer;
  }

  .hint {
    padding: 3px 10px;
    background: #16260f;
    color: #9fe0a0;
    font-size: 11px;
    border-bottom: 1px solid #1d3a1d;
    flex: 0 0 auto;
  }

  /* ---- 面板页签（单格视图）----
     30 px 高、横向可滑。它替代的是"滚动找面板"：834 px 宽能放下 4–5 个页签，
     再多就横滑，不会折行吃掉面板高度。 */
  .toolstrip,
  .utilities {
    display: flex;
    align-items: center;
    background: #0d151e;
  }
  .toolstrip {
    flex: none;
    min-width: 0;
    border-bottom: 1px solid #243243;
  }
  .strip-name {
    flex: 1;
    color: #b8cee0;
    padding-left: 12px;
    font-size: 12px;
  }
  .utilities {
    flex: none;
    gap: 5px;
    padding: 3px 7px;
    border-left: 1px solid #27394b;
  }
  .utilities :global(.fab) {
    position: static;
    width: 35px;
    height: 28px;
    border-radius: 6px;
    font-size: 14px;
    box-shadow: none;
  }
  .utilities :global(.drawer) {
    top: 76px;
    bottom: auto;
    max-height: calc(100dvh - 88px);
    width: min(400px, calc(100vw - 24px));
    overflow-y: auto;
  }
  .command-notice {
    background: #102d2b;
    color: #91e0c3;
    font-size: 12px;
    padding: 5px 12px;
  }
  .command-notice.failed {
    background: #382226;
    color: #ffb2a7;
  }
  .heartbeat {
    color: #91cabc;
    font-variant-numeric: tabular-nums;
  }
  .heartbeat.late {
    color: #ffbe6b;
  }
  .ptabs {
    min-width: 0;
    flex: 1 1 auto;
    display: flex;
    align-items: center;
    gap: 4px;
    padding: 0 6px;
    height: 34px;
    background: #0d151e;
    border-bottom: 1px solid #1d2b38;
    overflow-x: auto;
    overflow-y: hidden;
    scrollbar-width: none;
  }
  .ptabs::-webkit-scrollbar {
    display: none;
  }
  .ptab {
    flex: 0 0 auto;
    font: inherit;
    font-size: 11.5px;
    color: #9eb0bf;
    background: #121e29;
    border: 1px solid #273848;
    border-radius: 7px;
    padding: 3px 10px;
    min-height: 27px;
    line-height: 1.5;
    cursor: pointer;
    white-space: nowrap;
  }
  .ptab.all {
    padding: 1px 7px;
    color: #7f97a9;
  }
  .ptab:hover {
    color: #c9d7e2;
    border-color: #2b3d4f;
  }
  .ptab.on {
    color: #05130b;
    background: #35d07f;
    border-color: #35d07f;
    font-weight: 600;
  }
  .pcount {
    flex: 0 0 auto;
    padding-right: 4px;
    font-size: 11px;
    color: #5d7486;
    font-variant-numeric: tabular-nums;
  }

  .workspace {
    flex: 1 1 auto;
    min-height: 0;
    /* 8px：面板边框与屏幕边缘之间要留出可点的空白，2-4px 在手机上像贴边了 */
    padding: 10px;
    display: flex;
  }
  .workspace > :global(*) {
    flex: 1 1 auto;
    min-width: 0;
    min-height: 0;
  }
  /*
    一屏概览：四边留白压到 4/6 px。8 px 在 400 px 宽的屏上是可观的宽度损失，
    而且一屏模式没有滚动、不需要"手指从边缘划进来"的余量。
  */
  .workspace.fit {
    padding: 8px;
    overflow: hidden;
  }

  /* ---- 统一密度：只有一种形态（手机）----
     原来按 max-width:1100px 分两档，其中一档把面板里的字号压到 10px、
     padding 压到 1px —— 那就是"挤"的直接来源。现在不区分设备：
     控件 12px、触摸目标 30px、表格行留 3px 呼吸。
     用 !important 是因为各面板的 scoped 样式优先级更高，正常写法压不住。 */
  .workspace :global(button) {
    font-size: 12px !important;
    padding: 4px 10px !important;
    min-height: 30px;
  }
  .workspace :global(select),
  .workspace :global(input:not([type='checkbox']):not([type='radio']):not([type='range']):not([type='color'])) {
    font-size: 12px !important;
    padding: 3px 6px !important;
    min-height: 28px;
  }
  .workspace :global(input:is([type='checkbox'], [type='radio'])) {
    accent-color: #41c9ad;
    width: 16px;
    height: 16px;
    flex-shrink: 0;
  }
  .workspace :global(button:disabled) {
    cursor: not-allowed;
  }
  @media (pointer: coarse) {
    .workspace :global(button:not(.icon)),
    .workspace :global(select) {
      min-height: 36px;
    }
  }
  .workspace :global(th),
  .workspace :global(td) {
    font-size: 12px !important;
    padding: 3px 6px !important;
  }

  .workspace :global(button.tb),
  .workspace :global(select),
  .workspace :global(input[type='text']) {
    border-radius: 6px;
    font-variant-numeric: tabular-nums;
  }
  .workspace :global(:is(button, input, select, textarea, dialog)) {
    box-sizing: border-box;
    font-variant-numeric: tabular-nums;
  }
  .workspace :global(dialog) {
    max-width: 94vw;
    max-height: 88vh;
    overflow: auto;
    color: #d3e4ef;
    background: #101c27;
    border: 1px solid #345067;
    border-radius: 10px;
  }
  .workspace :global(dialog::backdrop) {
    background: #03080bb0;
  }
  .workspace :global(tbody tr:hover) {
    background-color: #4299cb15;
  }
  .workspace :global(td) {
    font-variant-numeric: tabular-nums;
  }
  .workspace :global(input[aria-invalid='true']) {
    border-color: #ff876f;
  }
  @media (orientation: landscape) and (max-height: 600px) {
    .bar {
      gap: 6px;
      padding: 3px 8px;
    }
    .workspace :global(td),
    .workspace :global(th) {
      padding: 2px 4px !important;
    }
  }
  .workspace :global(:is(button, input, select, textarea):focus-visible),
  .utilities :global(button:focus-visible) {
    outline: 2px solid #58d6b0;
    outline-offset: 1px;
  }
  @media (max-width: 1800px) {
    .bar .kv.name,
    .bar .kv.edition,
    .bar .wide-only,
    .bar .kv.dim {
      display: none;
    }
    .bar .vehicle {
      max-width: 190px;
      text-overflow: ellipsis;
      overflow: hidden;
      display: block;
    }
  }
  @media (max-width: 1560px) {
    .bar .vehicle,
    .bar .kv.src,
    .bar .kv.mission {
      display: none;
    }
  }
  @media (max-width: 980px) {
    .bar .flow,
    .bar .editbtn {
      display: none;
    }
  }
  /* ---- 手机顶栏：强制一行 ----
     横屏（高度 ≤ 520）与竖屏（宽度 ≤ 760）都命中。
     竖屏折行是"宽度不够"，横屏折行是"一行放不下" —— 两种都忍不了：
     400 px 高的屏上折成两行就是 40 px，等于一整条面板。
     横屏宽度富余，所以导出/导入/分享/重置/编辑原样留着；真正放不下的
     长文本（帧率、数据源、任务）一律收进「⋯」，那里有一份完整读数。 */
  @media (max-height: 520px), (max-width: 760px) {
    .bar {
      flex-wrap: nowrap;
      overflow-x: auto;
      overflow-y: hidden;
      gap: 4px 8px;
      padding: calc(2px + env(safe-area-inset-top)) 8px 2px;
      scrollbar-width: none;
    }
    .bar::-webkit-scrollbar {
      display: none;
    }
    /* 这些都是"第二眼信息"，全部在「⋯」里有一份 */
    .tele,
    .mission,
    .src,
    .name,
    .wide-only,
    .kv.dim,
    .kv.vehicle {
      display: none;
    }
    .bar :global(.btn),
    .bar :global(.mini) {
      flex: 0 0 auto;
      min-height: 28px;
      padding: 2px 8px;
    }
    .pill,
    .sel {
      flex: 0 0 auto;
    }
    /*
      「⋯」钉在右边：顶栏横滑时它必须一直能点到 ——
      它装的是"其余全部操作"，滑出去等于手机上没有入口。
    */
    .btn.more {
      position: sticky;
      right: 0;
      background: #0a1219;
      border-color: #24303d;
      z-index: 2;
    }
  }

  /* 竖屏再兜一层：宽度本来就紧，按钮也收进「⋯」 */
  @media (max-width: 760px) {
    .wide-only,
    .editbtn,
    .lang {
      display: none;
    }
    /* 「布局」两个字让位给下拉：下拉里本来就显示当前预设名 */
    .bar :global(.kv > b) {
      display: none;
    }
  }

  @media (orientation: landscape) and (pointer: coarse) {
    .app {
      box-sizing: border-box;
      padding: 0 env(safe-area-inset-right) env(safe-area-inset-bottom) env(safe-area-inset-left);
    }
    .workspace,
    .workspace.fit {
      padding: 3px;
    }
    .ptab {
      min-height: 32px;
      font-size: 13px;
    }
    .bar,
    .ptabs {
      scroll-padding-inline: 8px;
    }
    .workspace :global(button) {
      padding: 4px 7px !important;
    }
    .workspace :global(input:is([type='checkbox'], [type='radio'])) {
      width: 20px;
      height: 20px;
    }
    .workspace :global(:is(input, select, textarea)) {
      min-width: 0;
    }
  }
</style>
