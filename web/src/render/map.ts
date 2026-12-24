/**
 * 地图渲染（Canvas2D）。与 hud.ts 同一条路径：每帧只读预分配的 Float32Array，
 * 绘制循环里不创建对象（瓦片条目、轨迹点、航点都是预分配或缓存里的引用）。
 *
 * 三个必须讲清楚的实现决定：
 *
 * 1) **清晰度与 dpr**：瓦片是 256×256 的位图，如果直接按 CSS 像素 256 画到 dpr=2 的屏上，
 *    浏览器会把瓦片放大一倍——地图糊掉。做法是：取 k = ceil(log2(dpr)) 级**额外的瓦片层级**
 *    （tileZ = zoom + k），每张瓦片画成 256/2^k CSS px，这样 1 个瓦片像素正好落在 1 个物理像素上。
 *    所以 iPad(dpr=2) 上 zoom=15 实际拉的是 z=16 的瓦片，肉眼看到的是清晰图层。
 *
 * 2) **坐标系**：飞机给的是 WGS84，provider 可能是 GCJ-02。转换顺序严格是
 *    「先偏移（geo.wgs84ToProvider）→ 再投影（lonLatToWorldPx）」，见 docs/REVIEW.md 2.3。
 *    provider 名与 crs 必须显示在界面上——否则用户永远不知道自己在看哪个坐标系下的图。
 *
 * 3) **实测都是 xyz**：不写任何 y 翻转逻辑；唯一可能翻转的地方在 tiles.buildTileUrl
 *    （按 provider.tileScheme），而且当前 provider 表里没有 tms 条目。
 */

import { translate, type MessageKey, type UiLocale } from '../lib/i18n/translate.ts';

/** 纯模块不在 Svelte 运行时里：优先显式 locale；省略时读 setLang 写入的 rgcs.lang（Node/测试下回退 zh-CN）。 */
function runtimeLocale(): UiLocale {
  try {
    const ls = (globalThis as { localStorage?: { getItem(k: string): string | null } }).localStorage;
    return ls?.getItem('rgcs.lang') === 'en' ? 'en' : 'zh-CN';
  } catch {
    return 'zh-CN';
  }
}
const tr = (key: MessageKey, params?: Record<string, string | number>): string =>
  translate(runtimeLocale(), key, params);
import { get as telemetryView, commit, markClean, hasSeen } from '../state/telemetry';
import { TileCache, TILE_SIZE, type TileStats } from '../lib/tiles';
import {
  bearingDeg,
  distanceMeters,
  lonLatToWorldPx,
  worldPxToLonLat,
  wgs84ToProvider,
  gcj02ToWgs84,
  outOfChina
} from '../lib/geo';
import type { Provider } from '../lib/providers';
import { TrackRing } from './track';
import { precisePos, precisePosFresh } from '../state/precisePos';

/** 字段 id 用常量，不用显示名（PITFALLS C3） */
const F_YAW = 3;
const F_LAT = 7;
const F_LON = 8;
const F_ALT_REL = 10;

const MIN_ZOOM = 3;
/**
 * 允许放到的最高级别。
 *
 * 比数据源的上限（高德卫星 18）高 2 级：再往上没有更细的瓦片，
 * 靠 sc 把 z18 的瓦片放大 4 倍 —— 糊，但能看清单栋楼、单个航点的相对位置。
 * 观察现场细节时"糊而能对齐"比"不能放大"有用；要精确读数还是看坐标数字。
 */
const MAX_ZOOM = 20;
/** 航点上限（性能验收要求 1000+，留 4 倍余量） */
const MAX_WAYPOINTS = 4096;

const COLOR_BG = '#0a1017';
/** 瓦片还没下载完时的占位色（比背景亮一点，能看出"这里有东西在路上"） */
const MAX_MISSION = 10_000;
const COLOR_MISSION = '#4aa3ff';
const COLOR_MISSION_SEL = '#ffffff';
const COLOR_HOME = '#ffb020';
const COLOR_MISSION_LINK = 'rgba(74,163,255,0.75)';

const COLOR_TILE_PENDING = '#121d28';
const COLOR_TRACK = '#35d07f';
/** 日志航迹：橙色虚线，和实时轨迹（绿色实线）区分 */
const COLOR_LOG_TRACK = '#ffb020';
const COLOR_WAYPOINT = '#ffb020';
const COLOR_AIRCRAFT = '#ffffff';
const COLOR_TEXT = '#c9d7e2';
const COLOR_DIM = '#5d7486';

export interface MapStats {
  fps: number;
  zoom: number;
  tileZ: number;
  follow: boolean;
  waypoints: number;
  trackPoints: number;
  tiles: TileStats;
  /** 当前帧画了多少张瓦片 */
  drawnTiles: number;
  /** 视口内可见航点数 */
  visibleWaypoints: number;
}

export interface PlanEditor {
  kind: 'fence' | 'rally' | 'survey';
  preview?: { lat: number; lon: number }[];
  points: { lat: number; lon: number }[];
  dirty: boolean;
  busy: boolean;
  radius?: number | null;
  resize?(meters: number): void;
  add(lat: number, lon: number): void;
  move(index: number, lat: number, lon: number, first: boolean): void;
  undo(redo: boolean): void;
  remove(index: number): void;
}

export interface MapHandle {
  layers?: Partial<Record<PlanEditor['kind'], Pick<PlanEditor, 'kind' | 'points' | 'dirty'>>>;
  ruler?: { lat: number; lon: number }[];
  editor?: PlanEditor | null;
  start(): void;
  stop(): void;
  resize(): void;
  readonly fps: number;
  readonly zoom: number;
  readonly follow: boolean;
  readonly provider: Provider;
  /** 调试用只读视图：编辑态与航点数。canvas 里看不到，探针/排查需要它。 */
  readonly debug: { editEnabled: boolean; missionCount: number; hasHome: boolean };
  /** 当前视野中心（WGS-84）。任务模板以它为参考点 */
  readonly center: { lat: number; lon: number };
  tileBounds?(startX: number, startY: number, endX: number, endY: number): [number, number, number, number];
  setProvider(p: Provider): void;
  recenter(): void;
  /** 显式设置跟随（工具栏按钮用；拖动地图会自动置 false） */
  setFollow(v: boolean): void;
  /** 把飞机移回中心但**不改变跟随状态**（用户只想回中，不想被锁定视角） */
  centerOnAircraft(): void;

  /**
   * 地理围栏：以 home 为圆心画一个半径圈。
   * enabled=false 或 radius<=0 时清除。
   * 以 Home 为中心的圆形围栏（FENCE_TYPE bit1）。
   */
  setFence(enabled: boolean, radiusM: number): void;
  /** 覆盖航点（预分配 Float32Array，[lat, lon] 交错） */
  setWaypoints(pts: Float32Array, count: number): void;
  /** 追加单点 */
  pushWaypoint(lat: number, lon: number): void;
  /** 读统计（写进调用方给的对象，零分配） */
  tileView?: { pending: number; failed: number };
  retryFailed?: () => void;
  inBox?: (x: number, y: number, endX: number, endY: number) => number[];
  readStats(out: MapStats): void;
  setTrackVisible(v: boolean): void;
  /**
   * 设置日志航迹（来自 log.track）。count=0 即清除，并自动把视野调到这条航迹。
   *
   * **必须用 Float64Array**：经纬度 47.3977419 用 float32 只剩 7 位有效数字，
   * 放大到街区级会明显偏移（航点已经因此踩过一次）。
   */
  fitMission(): void;
  setLogTrack(lat: Float64Array, lon: Float64Array, count: number, fit?: boolean | 'auto'): void;
  setLogTrackVisible(v: boolean): void;
  /** 曲线游标位置：地图上标一个点（"那一刻飞机在哪儿"）。lat=null 清除。 */
  setLogCursor(lat: number | null, lon: number | null): void;
  /**
   * 任务航点。**必须用 Float64Array**：经纬度 47.3977419 用 float32 只剩 7 位有效数字，
   * 转成 int32（×1e7）后与飞控比对就对不上了（proto/mission.md §5 要求精确相等）。
   * count 是真实航点数（不含 home），seq 从 1 开始。
   */
  setMission(
    lat: Float64Array,
    lon: Float64Array,
    alt: Float32Array,
    count: number,
    homeLat: number,
    homeLon: number,
    hasHome: boolean,
    /**
     * 每个点是否**使用坐标**（1 = 用，0 = 不用）。
     *
     * DO_ 系动作（改变速/延时/设舵机…）的 mission item 里 lat/lon 是 0，
     * 但它们**不是航点**——画出来会在 (0,0)，连线会甩到非洲西海岸。
     * 掩码缺省时全部视为的用坐标（保持老调用方的行为）。
     */
    hasCoord?: Uint8Array
  ): void;
  setSelected(seq: number): void;
  setEditEnabled(v: boolean): void;
  /**
   * GUIDED 目标点。传 has=false 清除。
   *
   * 与航点分开画：航点是任务（固定航线），目标是**临时的**（飞到了就没意义）。
   * 混在一起会让用户以为目标点也是任务的一部分。
   *
   * 画成绿色水滴 + `Guided Mode : 高度` 标签（与 QGC 一致）：飞手要一眼看到
   * 「我刚点的那个点、以及要求的高度」，光一个点看不出去的是哪个方向的目标。
   *
   * `pending=true` 表示本地刚投递、还没等到 ack —— 画的标用虚线和半透明，
   * 不能让它看起来跟"飞控已接受"一样。
   */
  setGuidedTarget(lat: number, lon: number, alt: number, has: boolean, pending?: boolean): void;
  /** ROI 目标标记（DO_SET_ROI）：与航点/临时 Guided 目标分开画；has=false 清除。 */
  setProfilePoint(point: { lat: number; lon: number } | null): void;
  setProfileLeg(points: readonly { lat: number; lon: number }[]): void;
  setRoiMarker(lat: number, lon: number, alt: number, has: boolean): void;
  /** ROI 地图工具：开启后单击（未拖动）回调 onRoiPick；拖动仍用于平移地图。 */
  setRoiPickEnabled(v: boolean): void;
  /**
   * RTK 标记：基准站位置（RTCM 1005）与实际上报给 caster 的 GGA 位置。
   *
   * 为什么要画 GGA：走 IP 兜底时上报的位置在城市另一头，和飞机的真实位置差几十公里——
   * 光看数字没感觉，画在地图上才明白「caster 给的是那一片的改正数」。
   */
  /** 把地图移到指定坐标（RTK 面板的「在地图上显示」用） */
  centerOn(lat: number, lon: number, zoom?: number): void;
  setRtkMarks(
    base: { lat: number; lon: number } | null,
    gga: { lat: number; lon: number; source: string } | null
  ): void;
  /**
   * 空中交通目标标记（ADS-B / Remote ID）。面板把 trafficFeed 的目标投影成数组传入。
   * has=false 或空数组时清除。只画在视野内的点，不参与命中测试。
   */
  setTrafficMarks(
    marks: readonly { lat: number; lon: number; label: string; height: number | null }[],
    has: boolean
  ): void;
  /** 双击空白处添加航点（编辑开启时） */
  canSplitLeg?: (seq: number) => boolean;
  onSplitLeg?: (seq: number, lat: number, lon: number) => void;
  onAddWaypoint?: (lat: number, lon: number) => void;
  onMoveWaypoint?: (seq: number, lat: number, lon: number, start: boolean) => void;
  onSelectWaypoint?: (seq: number) => void;
  onDeleteWaypoint?: (seq: number) => void;
  /**
   * 右键（长按）地图。
   *
   * 回传 WGS84 坐标与**相对 canvas 的 CSS 像素坐标**——
   * 后者用于把菜单定位在鼠标附近，省得调用方再算一遍。
   */
  onContextMenu?: (lat: number, lon: number, x: number, y: number, index: number) => void;
  /** ROI 地图工具选点（WGS84；已还原 GCJ-02 偏移）。仅在 setRoiPickEnabled(true) 后触发。 */
  onRoiPick?: (lat: number, lon: number) => void;
}

export interface MapOptions {
  provider: Provider;
  initialZoom?: number;
  /**
   * 初始视野中心（WGS84）。不给就用北京。
   *
   * 有了它，刷新页面才不会每次都跳回北京 —— 现场的用户一天开着地图盯同一片
   * 田，每次刷新都从北京开始拉一遍瓦片，既慢又费流量。
   */
  initialCenter?: { lat: number; lon: number };
  /**
   * 用户**手动**移动视野后回调（拖动松手 / 滚轮缩放）。
   *
   * 只在用户操作后触发，不跟着飞机走 —— 跟随时中心每帧都在变，
   * 拿它存位置会变成「存的是飞机位置」，那和「上次看的是哪儿」是两回事。
   */
  onViewChange?: (lat: number, lon: number, zoom: number) => void;
}

export function createMap(canvas: HTMLCanvasElement, options: MapOptions): MapHandle {
  // 页面里同时有 HUD / 地图 / 曲线三个 canvas，探针靠标记找准这一个
  // （第一版探针用 document.querySelector('canvas') 抓到了 HUD，
  //  于是"双击加航点"测了个寂寞）。
  canvas.setAttribute('data-rgcs-map', '1');
  const got = canvas.getContext('2d', { alpha: false });
  if (got === null) {
    // 降级分支也要留痕：否则探针拿不到 __rgcsMap，会误以为"代码没加载"，
    // 而真实情况是 canvas 2D 上下文没拿到（headless/受限环境）。
    const degraded = { degraded: true } as unknown as MapHandle;
    (globalThis as unknown as Record<string, unknown>).__rgcsMap = degraded;
    return {
      start() {},
      stop() {},
      resize() {},
      get fps() {
        return 0;
      },
      get zoom() {
        return options.initialZoom ?? 16;
      },
      get follow() {
        return true;
      },
      // 降级分支没有渲染循环，视野中心恒等于初始中心
      get center() {
        const c = options.initialCenter ?? { lat: 39.9087, lon: 116.3975 };
        return { lat: c.lat, lon: c.lon };
      },
      // 空实现也要满足接口（这个分支是浏览器不支持 canvas 时的降级）
      get debug() {
        return { editEnabled: false, missionCount: 0, hasHome: false };
      },
      provider: options.provider,
      setProvider() {},
      recenter() {},
      setFollow() {},
      centerOnAircraft() {},

      setGuidedTarget() {},
      setProfilePoint() {},
      setProfileLeg() {},
      setRoiMarker() {},
      setRoiPickEnabled() {},
      setRtkMarks() {},
      setTrafficMarks() {},
      centerOn() {},
      setFence() {},
      setWaypoints() {},
      pushWaypoint() {},
      readStats() {},
      setTrackVisible() {},
      fitMission() {},
      setLogTrack() {},
      setLogTrackVisible() {},
      setLogCursor() {},
      setMission() {},
      setSelected() {},
      setEditEnabled() {}
    };
  }
  const ctx: CanvasRenderingContext2D = got;

  const cache = new TileCache();
  const tileView = { pending: 0, failed: 0 };
  const track = new TrackRing();
  const waypoints = new Float32Array(MAX_WAYPOINTS * 2);
  let waypointCount = 0;

  // ---- 任务航点（proto/mission.md §6）----
  const missionLat = new Float64Array(MAX_MISSION);
  const missionLon = new Float64Array(MAX_MISSION);
  const missionAlt = new Float32Array(MAX_MISSION);
  let missionCount = 0;
  /** 每个 mission item 是否使用坐标；全长 MAX_MISSION，避免每帧分配 */
  const missionHasCoord = new Uint8Array(MAX_MISSION);
  let missionHomeLat = Number.NaN;
  let missionHomeLon = Number.NaN;
  let hasMissionHome = false;
  // ---- 地理围栏（FENCE_ENABLE / FENCE_RADIUS）----
  let fenceEnabled = false;
  // ---- RTK 标记 ----
  let rtkBase: { lat: number; lon: number } | null = null;
  let rtkGga: { lat: number; lon: number; source: string } | null = null;
  // ---- 空中交通目标（ADS-B / Remote ID）----
  // 用普通数组而非响应式：渲染层是 rAF 直流，面板每 500 ms 调 setTrafficMarks 覆盖即可。
  let trafficMarks: readonly { lat: number; lon: number; label: string; height: number | null }[] = [];
  let trafficVisible = false;
  /** GUIDED 目标点（临时，飞到了就该被清掉） */
  let guidedHas = false;
  let guidedLat = 0;
  let guidedLon = 0;
  /** 目标高度（相对，米）—— 画在标签里，飞手才知道飞多高 */
  let guidedAlt = 0;
  /** true = 本地已投递但还没收到 ack（画虚线标） */
  let guidedPending = false;
  // ---- ROI（DO_SET_ROI）目标标记与选点工具 ----
  let roiHas = false;
  let profilePoint: { lat: number; lon: number } | null = null;
  let profileLeg: readonly { lat: number; lon: number }[] = [];
  let roiLat = 0;
  let roiLon = 0;
  let roiAlt = 0;
  let roiPickEnabled = false;
  let fenceRadiusM = 0;
  let selectedSeq = 0;
  let editEnabled = false;
  /** 正在拖动的航点 seq（0 = 没在拖） */
  let dragSeq = 0;
  let dragStart = false;
  let splitTap = 0;
  const splitMarks = new Map<number, { x: number; y: number }>();
  /** 上一帧的屏幕坐标缓存（命中测试用，pointerdown 时读它） */
  const missionScr = new Float32Array(MAX_MISSION * 2);

  let provider = options.provider;
  let zoom = Math.max(MIN_ZOOM, Math.min(MAX_ZOOM, Math.round(options.initialZoom ?? 16)));
  let follow = true;
  let trackVisible = true;

  /** 视图中心（WGS84，飞控原始坐标；切换 provider 时地理位置不变） */
  const startCenter = options.initialCenter ?? { lat: 39.9087, lon: 116.3975 };
  const centerWgs = { lat: startCenter.lat, lon: startCenter.lon };
  let hasAircraft = false;
  const aircraftWgs = { lat: startCenter.lat, lon: startCenter.lon };

  //
  // 高精度位置：遥测字段 7/8 是 f32（经度分辨率约 0.85 m，画轨迹会成锯齿），
  // 服务端每秒把 GLOBAL_POSITION_INT 的 int32 原值算成 f64 通过 stats 帧带下来。
  // 见 state/precisePos.ts。
  let aircraftYaw = 0;

  let cssW = 1;
  let cssH = 1;
  let dpr = 1;
  /** 额外瓦片层级：dpr=2 时 k=1（用 z+1 的瓦片，1:1 物理像素） */
  let extraZ = 0;
  /** 1 CSS px 对应的 tileZ 级世界像素数 = 2^k */
  let worldPerCss = 1;

  let raf = 0;
  let running = false;
  let observer: ResizeObserver | null = null;
  /** 回调里要用到返回出去的 handle（onAddWaypoint 等是使用者挂上来的） */
  let handle: MapHandle | null = null;

  // fps
  let fps = 0;
  let fpsFrames = 0;
  let fpsStart = 0;
  let lastTs = 0;

  // 每帧复用的统计对象
  const stats: MapStats = {
    fps: 0,
    zoom: 16,
    tileZ: 17,
    follow: true,
    waypoints: 0,
    trackPoints: 0,
    tiles: { ready: 0, pending: 0, failed: 0, cached: 0, requests: 0 },
    drawnTiles: 0,
    visibleWaypoints: 0
  };

  /**
   * 当前应该取哪一级瓦片。
   *
   * = 屏幕缩放 + 高分屏补偿（extraZ），再**按图源上限截断**。
   * 截断后瓦片会被放大绘制（sc 已经包含这部分倍率），画面变糊但不会出现
   * 「此区域无卫星图」那种灰块 —— 高德卫星 z19 返回的就是这张占位图。
   */
  function tileZoom(): number {
    const want = zoom + extraZ;
    const capped = Math.min(want, provider.maxZoom);
    return Math.max(0, capped);
  }

  function recomputeScale(): void {
    /*
     * 额外层级 **封顶 1**。
     *
     * 原来的 ceil(log2(dpr)) 在 dpr=3 的手机上给 2，于是 tileZ = zoom + 2：
     * 同样一块屏幕要拉 4 倍的瓦片（一屏 20 张变 80 张），而清晰度只是从
     * "放大 1.5 倍"提升到"像素完美"。现场常常是弱网，这个交换不划算 ——
     * 1.5 倍插值在地图这种低频图像上肉眼几乎看不出，流量和首屏时间却是 4 倍。
     *
     * dpr=2（iPad / 常见笔记本）本来就是 1，不受影响。
     */
    extraZ = Math.min(1, Math.max(0, Math.ceil(Math.log2(Math.max(1, dpr)))));
    worldPerCss = 2 ** extraZ;
    // zoom 上限让 tileZ 不超过 18（高德最大级别）
    if (zoom + extraZ > MAX_ZOOM) zoom = MAX_ZOOM - extraZ;
  }

  function resize(): void {
    const rect = canvas.getBoundingClientRect();
    const w = Math.max(1, Math.round(rect.width));
    const h = Math.max(1, Math.round(rect.height));
    const d = Math.min(3, window.devicePixelRatio || 1);
    if (w === cssW && h === cssH && d === dpr) return;
    cssW = w;
    cssH = h;
    dpr = d;
    canvas.width = Math.round(w * dpr);
    canvas.height = Math.round(h * dpr);
    recomputeScale();
  }

  /** WGS84 → 当前 provider + tileZ 级的世界像素 */
  function projectWorld(lat: number, lon: number, z: number, out: { x: number; y: number }): void {
    const p = wgs84ToProvider(lat, lon, provider.crs);
    const w = lonLatToWorldPx(p.lat, p.lon, z);
    out.x = w.x;
    out.y = w.y;
  }

  // 复用的临时对象（绘制循环里不 new）
  const tmpWorld = { x: 0, y: 0 };

  // ---- 投影缓存 ----
  // 为什么需要：1000+ 航点 × 每点一次 GCJ-02 转换（每次约 20 次三角函数），
  // 每帧重算是 2 万次 sin/cos，iPad 上直接吃掉 3–5 ms。
  // 世界坐标只在「zoom(→tileZ) 或 provider 或数据本身」变化时才变，所以按这三个条件失效。
  const wpWorldX = new Float32Array(MAX_WAYPOINTS);
  const wpWorldY = new Float32Array(MAX_WAYPOINTS);

  // ---- 日志航迹（来自文件，与实时轨迹分开画）----
  const logTrack = { lat: new Float64Array(0), lon: new Float64Array(0), count: 0 };
  let logTrackWorldX = new Float64Array(0);
  let logTrackWorldY = new Float64Array(0);
  let logTrackKey = '';
  let logTrackDirty = true;
  let logTrackVisible = true;
  /** 曲线游标对应的位置（null = 不画）。地图上画"那一刻飞机在哪儿" */
  const logCursor = { lat: Number.NaN, lon: Number.NaN };
  let wpKey = '';
  let trackKey = '';
  let wpDirty = true;
  let trackDirty = true;

  function ensureWaypointProjection(tileZ: number): void {
    const key = provider.id + ':' + tileZ;
    if (!wpDirty && key === wpKey) return;
    wpKey = key;
    wpDirty = false;
    for (let i = 0; i < waypointCount; i++) {
      const p = wgs84ToProvider(waypoints[i * 2], waypoints[i * 2 + 1], provider.crs);
      const w = lonLatToWorldPx(p.lat, p.lon, tileZ);
      wpWorldX[i] = w.x;
      wpWorldY[i] = w.y;
    }
  }

  function ensureTrackProjection(tileZ: number): void {
    const key = provider.id + ':' + tileZ;
    if (!trackDirty && key === trackKey) return;
    const reproject = key !== trackKey;
    trackKey = key;
    trackDirty = false;
    for (let i = 0; i < track.count; i++) {
      const idx = track.indexAt(i);
      if (!reproject && Number.isFinite(track.x[idx])) continue;
      const p = wgs84ToProvider(track.lat[idx], track.lon[idx], provider.crs);
      const w = lonLatToWorldPx(p.lat, p.lon, tileZ);
      track.x[idx] = w.x;
      track.y[idx] = w.y;
    }
  }

  function ensureLogTrackProjection(tileZ: number): void {
    const key = provider.id + ':' + tileZ;
    if (!logTrackDirty && key === logTrackKey) return;
    logTrackKey = key;
    logTrackDirty = false;
    for (let i = 0; i < logTrack.count; i++) {
      const p = wgs84ToProvider(logTrack.lat[i]!, logTrack.lon[i]!, provider.crs);
      const w = lonLatToWorldPx(p.lat, p.lon, tileZ);
      logTrackWorldX[i] = w.x;
      logTrackWorldY[i] = w.y;
    }
  }

  const wpScr = { x: 0, y: 0 };
  const homeScr = { x: 0, y: 0, ok: false };

  /**
   * 画任务航点。
   * home 单独画成 H 图标、**不参与编号**（PITFALLS A7：seq=0 是 home，用户不该把它当成第一条航点）。
   * 真实航点从 1 开始编号，与飞控 seq 一致。
   */
  function drawMission(tileZ: number, left: number, top: number, sc: number): void {
    // GUIDED 目标也在这一段画：空航点表时「飞到此处」同样得看得见标
    splitMarks.clear();
    if (missionCount === 0 && !hasMissionHome && !guidedHas) return;

    // 先投影一次（命中测试也用这份缓存）。
    // **必须减去视口左上角**：projectWorld 给的是 tileZ 级世界像素（z=16 时上千万），
    // 直接画到 620×311 的 canvas 上等于画到屏幕外。
    // 这个 bug 让航点"数据在、画面没有"，而 DOM 里看不出任何异常。
    for (let i = 0; i < missionCount; i++) {
      projectWorld(missionLat[i]!, missionLon[i]!, tileZ, wpScr);
      missionScr[i * 2] = (wpScr.x - left) * sc;
      missionScr[i * 2 + 1] = (wpScr.y - top) * sc;
    }
    homeScr.ok = false;
    if (hasMissionHome && Number.isFinite(missionHomeLat)) {
      projectWorld(missionHomeLat, missionHomeLon, tileZ, wpScr);
      homeScr.x = (wpScr.x - left) * sc;
      homeScr.y = (wpScr.y - top) * sc;
      homeScr.ok = true;
    }

    ctx.lineWidth = 1.5;
    ctx.strokeStyle = COLOR_MISSION_LINK;
    ctx.setLineDash([]);
    ctx.beginPath();
    let started = false;
    for (let i = 0; i < missionCount; i++) {
      // 不用坐标的动作（改变速/延时…）**跳过但不打断连线**。
      //
      // 为什么不断开：飞控的执行顺序是「飞完 1 -> 在当前位置执行改变速 -> 飞 3」，
      // 所以 1 和 3 之间**是有航路的**。断开成两段会让用户以为要分开飞两趟。
      // 我们只是不能把这个点本身画到 (0,0) 上。
      if (missionHasCoord[i] === 0) continue;
      const x = missionScr[i * 2]!;
      const y = missionScr[i * 2 + 1]!;
      if (!started) {
        ctx.moveTo(x, y);
        started = true;
      } else {
        ctx.lineTo(x, y);
      }
    }
    ctx.stroke();

    // home → 第一个真正参与导航的航点：虚线（提示"从这里出发"）。
    // ROI / DO_ 动作不参与导航，不能把虚线连到它们身上。
    const firstNav = missionHasCoord.subarray(0, missionCount).findIndex((v) => v !== 0);
    if (homeScr.ok && firstNav >= 0) {
      ctx.strokeStyle = 'rgba(255,176,32,0.55)';
      ctx.setLineDash([5, 4]);
      ctx.beginPath();
      ctx.moveTo(homeScr.x, homeScr.y);
      ctx.lineTo(missionScr[firstNav * 2]!, missionScr[firstNav * 2 + 1]!);
      ctx.stroke();
      ctx.setLineDash([]);
    }

    // home 图标
    if (homeScr.ok) {
      ctx.fillStyle = COLOR_HOME;
      ctx.strokeStyle = '#1a1205';
      ctx.lineWidth = 1;
      ctx.beginPath();
      ctx.moveTo(homeScr.x, homeScr.y - 7);
      ctx.lineTo(homeScr.x + 7, homeScr.y);
      ctx.lineTo(homeScr.x, homeScr.y + 7);
      ctx.lineTo(homeScr.x - 7, homeScr.y);
      ctx.closePath();
      ctx.fill();
      ctx.stroke();
      ctx.fillStyle = '#1a1205';
      ctx.font = 'bold 9px ui-monospace, SFMono-Regular, Menlo, monospace';
      ctx.textAlign = 'center';
      ctx.textBaseline = 'middle';
      ctx.fillText('H', homeScr.x, homeScr.y + 0.5);
    }

    if (editEnabled && !roiPickEnabled && !handle?.editor) {
      ctx.save();
      ctx.textAlign = 'center';
      ctx.textBaseline = 'middle';
      for (let i = 1; i < missionCount; i++) {
        if (!handle?.canSplitLeg?.(i)) continue;
        const ax = missionScr[2 * i - 2]!,
          ay = missionScr[2 * i - 1]!;
        const bx = missionScr[2 * i]!,
          by = missionScr[2 * i + 1]!;
        const x = (ax + bx) / 2,
          y = (ay + by) / 2;
        if (x < 0 || y < 0 || x > cssW || y > cssH) continue;
        if (dragSeq === i || dragSeq === i + 1) {
          const a = { lat: missionLat[i - 1]!, lon: missionLon[i - 1]! };
          const b = { lat: missionLat[i]!, lon: missionLon[i]! };
          const label = distanceMeters(a, b).toFixed(1) + ' m · ' + (Math.round(bearingDeg(a, b)) % 360) + '°';
          ctx.font = 'bold 11px ui-monospace, monospace';
          const width = ctx.measureText(label).width + 12;
          ctx.fillStyle = '#081621ec';
          ctx.fillRect(x - width / 2, y - 26, width, 19);
          ctx.fillStyle = '#87f8de';
          ctx.fillText(label, x, y - 16);
        } else if (!dragSeq && Math.hypot(ax - bx, ay - by) >= 78) {
          splitMarks.set(i, { x, y });
          ctx.beginPath();
          ctx.arc(x, y, 9, 0, Math.PI * 2);
          ctx.fillStyle = '#0b2132e8';
          ctx.fill();
          ctx.strokeStyle = '#91daff';
          ctx.lineWidth = 1.5;
          ctx.stroke();
          ctx.beginPath();
          ctx.moveTo(x - 4, y);
          ctx.lineTo(x + 4, y);
          ctx.moveTo(x, y - 4);
          ctx.lineTo(x, y + 4);
          ctx.stroke();
        }
      }
      ctx.restore();
    }

    // 航点 + 编号（从 1 开始）
    for (let i = 0; i < missionCount; i++) {
      // 不用坐标的动作没有位置可画；跳过标记但**编号仍然占位**（seq 不变）
      if (missionHasCoord[i] === 0) continue;
      const x = missionScr[i * 2]!;
      const y = missionScr[i * 2 + 1]!;
      const seq = i + 1;
      const sel = seq === selectedSeq;
      ctx.beginPath();
      ctx.arc(x, y, sel ? 7 : 5, 0, Math.PI * 2);
      ctx.fillStyle = sel ? COLOR_MISSION_SEL : COLOR_MISSION;
      ctx.fill();
      ctx.strokeStyle = '#0a1219';
      ctx.lineWidth = 1.5;
      ctx.stroke();
      ctx.fillStyle = sel ? '#0a1219' : '#dce8f2';
      ctx.font = 'bold 9px ui-monospace, SFMono-Regular, Menlo, monospace';
      ctx.textAlign = 'center';
      ctx.textBaseline = 'middle';
      ctx.fillText(String(seq), x, y + 0.5);
      // 高度标签（只在缩放较大时画，避免糊成一片）
      if (zoom >= 14) {
        ctx.fillStyle = 'rgba(201,215,226,0.8)';
        ctx.font = '9px ui-monospace, SFMono-Regular, Menlo, monospace';
        ctx.textAlign = 'left';
        ctx.fillText(missionAlt[i]!.toFixed(0) + 'm', x + 8, y - 6);
      }
    }

    // ---- GUIDED 目标点（「飞到此处」）----
    // 与圆形航点在形状/颜色上区分开：它是临时目标，不是任务的一部分。
    if (guidedHas) {
      projectWorld(guidedLat, guidedLon, tileZ, wpScr);
      const gx = (wpScr.x - left) * sc;
      const gy = (wpScr.y - top) * sc;
      if (hasAircraft) {
        // 飞机 -> 目标：虚线（飞手一眼看出"它要我往哪边飞"）
        projectWorld(aircraftWgs.lat, aircraftWgs.lon, tileZ, wpScr);
        const ax = (wpScr.x - left) * sc;
        const ay = (wpScr.y - top) * sc;
        ctx.save();
        ctx.setLineDash([4, 4]);
        ctx.strokeStyle = guidedPending ? 'rgba(46,204,113,0.45)' : 'rgba(46,204,113,0.8)';
        ctx.lineWidth = 1.5;
        ctx.beginPath();
        ctx.moveTo(ax, ay);
        ctx.lineTo(gx, gy);
        ctx.stroke();
        ctx.restore();
      }
      drawGuidedPin(gx, gy, guidedAlt, guidedPending);
    }
  }

  /**
   * 「飞到此处」的位置标识：绿色水滴 + `Guided Mode : 高度` 标签。
   *
   * 为什么不是原来的紫色菱形：菱形只说明"这儿有个目标"，看不出**高度**，
   * 也不像地图上的目标标（QGC / Mission Planner 都是 pin）。现场飞手要在远处
   * 一眼对上「我点的那块田 + 我要它飞 50 m」。
   *
   * 水滴的**尖端**才是目标坐标（`gy`），圆头在上方 —— 画反了就是"差一个图标的距离"。
   */
  function drawGuidedPin(gx: number, gy: number, alt: number, pending: boolean): void {
    const headR = 6.5;
    const headY = gy - 15;

    ctx.beginPath();
    // 上半圆（π → 2π 经过正上方），再从两侧收到尖端
    ctx.arc(gx, headY, headR, Math.PI, 0);
    ctx.quadraticCurveTo(gx + headR, headY + 8, gx, gy);
    ctx.quadraticCurveTo(gx - headR, headY + 8, gx - headR, headY);
    ctx.closePath();
    ctx.fillStyle = pending ? 'rgba(46,204,113,0.35)' : 'rgba(46,204,113,0.95)';
    ctx.fill();
    ctx.save();
    ctx.lineWidth = 1.5;
    ctx.setLineDash(pending ? [3, 2] : []);
    ctx.strokeStyle = pending ? 'rgba(190,255,215,0.9)' : '#0a1219';
    ctx.stroke();
    ctx.restore();

    // 中心白点：远距离（缩得小）时也能看出这是个"点标"而不是一团绿色
    ctx.beginPath();
    ctx.arc(gx, headY, 2, 0, Math.PI * 2);
    ctx.fillStyle = 'rgba(255,255,255,0.9)';
    ctx.fill();

    // ---- 标签 ----
    const label = 'Guided Mode : ' + Math.round(alt) + ' m' + (pending ? tr('full.full-studio.map.pending') : '');
    ctx.font = 'bold 11px ui-monospace, SFMono-Regular, Menlo, monospace';
    const boxW = ctx.measureText(label).width + 14;
    const boxH = 18;

    // 默认贴 pin 右上；出画布右/上边界就翻到左侧/下方（与右键菜单同一套规则）
    let bx = gx + 10;
    if (bx + boxW > cssW - 2) bx = gx - 10 - boxW;
    bx = Math.max(2, Math.min(bx, cssW - boxW - 2));
    let by = headY - boxH - 5;
    if (by < 2) by = gy + 5;
    by = Math.max(2, Math.min(by, cssH - boxH - 2));

    // 连接线：pin 头部 -> 标签靠 pin 的那条边
    ctx.beginPath();
    ctx.strokeStyle = 'rgba(220,255,235,0.55)';
    ctx.lineWidth = 1;
    ctx.moveTo(gx, headY);
    ctx.lineTo(bx < gx ? bx + boxW : bx, by + boxH / 2);
    ctx.stroke();

    // 白底圆角 + 深蓝字（QGC 同款配色：白牌蓝字）
    ctx.beginPath();
    roundRectPath(bx, by, boxW, boxH, 4);
    ctx.fillStyle = pending ? 'rgba(255,255,255,0.78)' : 'rgba(255,255,255,0.94)';
    ctx.fill();
    ctx.strokeStyle = pending ? 'rgba(46,204,113,0.5)' : 'rgba(11,48,96,0.55)';
    ctx.lineWidth = 1;
    ctx.stroke();

    ctx.fillStyle = '#0b3060';
    ctx.font = 'bold 11px ui-monospace, SFMono-Regular, Menlo, monospace';
    ctx.textAlign = 'center';
    ctx.textBaseline = 'middle';
    ctx.fillText(label, bx + boxW / 2, by + boxH / 2 + 0.5);

    // 复位：这段之后还有叠加信息要画（比例尺/坐标系），别把自己的对齐方式留给它们
    ctx.textAlign = 'left';
    ctx.textBaseline = 'alphabetic';
  }

  /**
   * ROI（任务兴趣点）标记：洋红靶环 + `ROI 高度` 标签。
   * 它不是航点：不参与航线连线，也不画序号；坐标用 WGS84，与其它任务标记同一投影/GCJ-02 还原路径。
   */
  function drawRoiMarker(tileZ: number, left: number, top: number, sc: number): void {
    if (!roiHas) return;
    projectWorld(roiLat, roiLon, tileZ, wpScr);
    const x = (wpScr.x - left) * sc;
    const y = (wpScr.y - top) * sc;
    const r = 11;
    ctx.save();
    ctx.setLineDash([]);
    // 淡色靶盘 + 外环
    ctx.beginPath();
    ctx.arc(x, y, r, 0, Math.PI * 2);
    ctx.fillStyle = 'rgba(240,171,252,0.16)';
    ctx.fill();
    ctx.strokeStyle = '#f0abfc';
    ctx.lineWidth = 2;
    ctx.stroke();
    // 十字准星与中心点
    ctx.lineWidth = 1.5;
    ctx.beginPath();
    ctx.moveTo(x - r - 6, y);
    ctx.lineTo(x + r + 6, y);
    ctx.moveTo(x, y - r - 6);
    ctx.lineTo(x, y + r + 6);
    ctx.stroke();
    ctx.beginPath();
    ctx.arc(x, y, 3, 0, Math.PI * 2);
    ctx.fillStyle = '#f0abfc';
    ctx.fill();
    // 深色底牌，浅色地图上也能读清
    const label = 'ROI ' + Math.round(roiAlt) + 'm';
    ctx.font = 'bold 11px ui-monospace, SFMono-Regular, Menlo, monospace';
    ctx.textAlign = 'left';
    ctx.textBaseline = 'middle';
    const tw = ctx.measureText(label).width;
    const lx = x + r + 8;
    const ly = y - r - 4;
    ctx.fillStyle = 'rgba(38,12,52,0.88)';
    ctx.fillRect(lx - 4, ly - 9, tw + 8, 18);
    ctx.fillStyle = '#f0abfc';
    ctx.fillText(label, lx, ly + 0.5);
    ctx.restore();
  }

  /** 圆角矩形路径。不用 `ctx.roundRect`：现场那台 WebView2 上不一定有。 */
  function roundRectPath(x: number, y: number, w: number, h: number, r: number): void {
    const rr = Math.min(r, w / 2, h / 2);
    ctx.moveTo(x + rr, y);
    ctx.lineTo(x + w - rr, y);
    ctx.quadraticCurveTo(x + w, y, x + w, y + rr);
    ctx.lineTo(x + w, y + h - rr);
    ctx.quadraticCurveTo(x + w, y + h, x + w - rr, y + h);
    ctx.lineTo(x + rr, y + h);
    ctx.quadraticCurveTo(x, y + h, x, y + h - rr);
    ctx.lineTo(x, y + rr);
    ctx.quadraticCurveTo(x, y, x + rr, y);
    ctx.closePath();
  }

  /** 命中测试：返回 seq（1 起），0 = 没命中。读上一帧的屏幕缓存。 */
  function hitMission(sx: number, sy: number): number {
    let best = 0;
    let bestD = 16 * 16;
    for (let i = 0; i < missionCount; i++) {
      if (missionHasCoord[i] === 0) continue;
      const dx = missionScr[i * 2]! - sx;
      const dy = missionScr[i * 2 + 1]! - sy;
      const d = dx * dx + dy * dy;
      if (d < bestD) {
        bestD = d;
        best = i + 1;
      }
    }
    return best;
  }

  /**
   * 画圆形围栏。
   *
   * 只以已知 Home 为圆心，虚线表示本地半径草稿。
   * 半径在图上是**像素**，所以要用 metersPerCssPx 换算——这个值随纬度和缩放变，
   * 不能写死。
   */
  function drawFence(tileZ: number, left: number, top: number, sc: number, mPerCss: number): void {
    circle = null;
    const preview = handle?.editor?.radius;
    const radius = preview ?? fenceRadiusM;
    if ((preview == null && !fenceEnabled) || !(radius > 0)) return;
    if (!Number.isFinite(mPerCss) || mPerCss <= 0) return;

    if (!hasMissionHome) return;
    const cLat = missionHomeLat;
    const cLon = missionHomeLon;
    if (!Number.isFinite(cLat) || !Number.isFinite(cLon)) return;

    projectWorld(cLat, cLon, tileZ, wpScr);
    const cx = (wpScr.x - left) * sc;
    const cy = (wpScr.y - top) * sc;
    const rPx = radius / mPerCss;
    if (preview != null) circle = { cx, cy, rPx, mPerCss };
    // 完全在视口外就不画（半径可能上万米）
    if (cx + rPx < 0 || cy + rPx < 0 || cx - rPx > cssW || cy - rPx > cssH) return;

    ctx.save();
    ctx.lineWidth = 1.5;
    ctx.strokeStyle = 'rgba(255,107,107,0.85)';
    ctx.setLineDash(preview == null ? [] : [6, 6]);
    ctx.beginPath();
    ctx.arc(cx, cy, rPx, 0, Math.PI * 2);
    ctx.stroke();
    // 半透明填充，让"围栏内"一眼可辨
    ctx.fillStyle = 'rgba(255,107,107,0.06)';
    ctx.fill();
    ctx.setLineDash([]);

    // 半径标注放在圆的右上 45° 处
    const lx = cx + rPx * 0.71;
    const ly = cy - rPx * 0.71;
    ctx.fillStyle = 'rgba(255,107,107,0.95)';
    ctx.font = 'bold 11px ui-monospace, SFMono-Regular, Menlo, monospace';
    ctx.fillText(
      (preview == null ? tr('full.full-studio.map.fence') : tr('full.full-studio.map.draft')) +
        Math.round(radius) +
        ' m',
      lx + 4,
      ly - 4
    );
    ctx.restore();
  }

  let circle: { cx: number; cy: number; rPx: number; mPerCss: number } | null = null;
  let resizing = false;
  let firstMove = true;
  let planDrag = -1;
  let planHits: { x: number; y: number }[] = [];
  function hitPlan(x: number, y: number): number {
    return planHits.findIndex((p) => Math.hypot(p.x - x, p.y - y) <= 14);
  }

  function drawPlan(
    editor: Pick<PlanEditor, 'kind' | 'points' | 'dirty'>,
    z: number,
    left: number,
    top: number,
    sc: number
  ): void {
    const polygon = editor.kind !== 'rally';
    const survey = editor.kind === 'survey';
    const hits = editor.points.map(({ lat, lon }) => {
      projectWorld(lat, lon, z, wpScr);
      return { x: (wpScr.x - left) * sc, y: (wpScr.y - top) * sc };
    });
    if (editor === handle?.editor) planHits = hits;
    ctx.save();
    ctx.strokeStyle = survey ? '#95ceff' : polygon ? '#ffc45a' : '#5ce6e1';
    ctx.lineWidth = 2;
    if (polygon && hits.length > 1) {
      ctx.beginPath();
      for (const p of hits) ctx.lineTo(p.x, p.y);
      if (hits.length >= 3) {
        ctx.closePath();
        ctx.fillStyle = survey ? '#49aaff26' : '#ffb72a26';
        ctx.fill();
      }
      if (editor.dirty) ctx.setLineDash([6, 4]);
      ctx.stroke();
      ctx.setLineDash([]);
    }
    ctx.textAlign = 'center';
    ctx.textBaseline = 'middle';
    ctx.font = 'bold 11px system-ui';
    hits.forEach(({ x, y }, i) => {
      ctx.beginPath();
      ctx.arc(x, y, 11, 0, Math.PI * 2);
      ctx.fillStyle = '#101c28';
      ctx.fill();
      ctx.stroke();
      ctx.fillStyle = '#fff';
      ctx.fillText(polygon ? String(i + 1) : 'R' + i, x, y, 19);
    });
    ctx.restore();
  }

  function drawRuler(z: number, left: number, top: number, sc: number): void {
    const points = handle?.ruler;
    if (!points?.length) return;
    ctx.save();
    ctx.strokeStyle = '#145570';
    ctx.fillStyle = '#fff';
    ctx.lineWidth = 3;
    ctx.beginPath();
    for (const { lat, lon } of points) {
      projectWorld(lat, lon, z, wpScr);
      ctx.lineTo((wpScr.x - left) * sc, (wpScr.y - top) * sc);
    }
    ctx.stroke();
    for (const { lat, lon } of points) {
      projectWorld(lat, lon, z, wpScr);
      ctx.beginPath();
      ctx.arc((wpScr.x - left) * sc, (wpScr.y - top) * sc, 5, 0, Math.PI * 2);
      ctx.fill();
      ctx.stroke();
    }
    ctx.restore();
  }

  function drawFrame(now: number): void {
    raf = requestAnimationFrame(drawFrame);

    if (lastTs !== 0 && now - lastTs > 1000) {
      fpsStart = now;
      fpsFrames = 0;
    }
    lastTs = now;
    fpsFrames++;
    if (fpsStart === 0) fpsStart = now;
    const win = now - fpsStart;
    if (win >= 500) {
      fps = (fpsFrames * 1000) / win;
      fpsStart = now;
      fpsFrames = 0;
    }

    // 1) 把遥测写入端同步到读取端（与 HUD 共用同一套双缓冲）
    commit();
    const v = telemetryView();

    const havePos = hasSeen(F_LAT) && hasSeen(F_LON);
    if (havePos) {
      hasAircraft = true;
      // 优先使用原始定位或 stats 中的双精度坐标。
      if (precisePosFresh()) {
        aircraftWgs.lat = precisePos.lat;
        aircraftWgs.lon = precisePos.lon;
      } else {
        aircraftWgs.lat = v[F_LAT];
        aircraftWgs.lon = v[F_LON];
      }
      aircraftYaw = v[F_YAW] * (180 / Math.PI);
      if (track.moved(aircraftWgs.lat, aircraftWgs.lon)) {
        track.push(aircraftWgs.lat, aircraftWgs.lon);
        trackDirty = true;
      }
      if (follow) {
        centerWgs.lat = aircraftWgs.lat;
        centerWgs.lon = aircraftWgs.lon;
      }
    }

    const tileZ = tileZoom();
    // 瓦片像素 → CSS px。被 maxZoom 截断时（tileZ < zoom+extraZ）要相应放大：
    // 一个 tileZ 级世界像素 = 2^(want-tileZ) 个理想级世界像素。
    const sc = Math.pow(2, zoom + extraZ - tileZ) / worldPerCss;

    // 中心（provider 坐标系下的世界像素）
    const c = wgs84ToProvider(centerWgs.lat, centerWgs.lon, provider.crs);
    const centerWorld = lonLatToWorldPx(c.lat, c.lon, tileZ);

    const left = centerWorld.x - cssW / 2 / sc;
    const top = centerWorld.y - cssH / 2 / sc;
    const right = left + cssW / sc;
    const bottom = top + cssH / sc;

    ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
    ctx.fillStyle = COLOR_BG;
    ctx.fillRect(0, 0, cssW, cssH);
    /*
     * 放大超过数据源上限时（sc > 1），关掉双线性插值：
     * 逐像素放大的边界更利落，而且省掉每张瓦片的插值开销 ——
     * 一屏 40 张 256×256 图在软件渲染下这笔钱不小。缩小（sc < 1）时保留插值，
     * 否则瓦片边缘会出现锯齿。
     */
    ctx.imageSmoothingEnabled = sc <= 1.2;

    // ---- 瓦片 ----
    const maxTile = 2 ** tileZ - 1;
    const tx0 = Math.max(0, Math.floor(left / TILE_SIZE));
    const tx1 = Math.min(maxTile, Math.floor(right / TILE_SIZE));
    const ty0 = Math.max(0, Math.floor(top / TILE_SIZE));
    const ty1 = Math.min(maxTile, Math.floor(bottom / TILE_SIZE));
    const tileCss = TILE_SIZE * sc;
    // 优先级 = 瓦片中心到屏幕中心的距离（归一化到 0..100）。
    // 渲染层是最清楚「用户在盯哪儿」的地方，所以在这里算，而不是让缓存去猜。
    const diagPx = Math.max(cssW, cssH);
    const midX = cssW / 2;
    const midY = cssH / 2;
    // sc 使得 tileCss 是整数（最常见：缩放级别整数，sc=1）时，走 1:1 拷贝快路径
    const tileCssInt = Math.round(tileCss);
    const exactTile = Math.abs(tileCss - tileCssInt) < 0.01;
    tileView.pending = tileView.failed = 0;
    let drawn = 0;
    // 当前视野的瓦片 + 优先级，交给后端预取（见 TileCache.requestPrefetch）
    const pf: number[] = [];

    for (let ty = ty0; ty <= ty1; ty++) {
      for (let tx = tx0; tx <= tx1; tx++) {
        const dx = (tx * TILE_SIZE - left) * sc;
        const dy = (ty * TILE_SIZE - top) * sc;
        const pri = Math.round((Math.hypot(dx + tileCss / 2 - midX, dy + tileCss / 2 - midY) / diagPx) * 100);
        const entry = cache.get(provider, tileZ, tx, ty, 'base', pri);
        if (!entry) {
          if (cache.baseFailed(provider, tileZ, tx, ty)) tileView.failed++;
          else tileView.pending++;
        }
        if (entry === undefined && pf.length < 288) pf.push(tx, ty, pri);
        if (entry === undefined || entry.img === null) {
          // ---- 父层兜底 ----
          //
          // 这一格还没好（磁盘有也要等 img.onload 的下一个事件循环）。直接抹纯色的话，
          // 用户看到的就是「明明缓存好了，还是要闪一下」。
          // 所以退到 z-1 / z-2 / z-3 找一张**已经解码好**的父瓦片放大铺上：
          // 分辨率低一点，但视觉上是「暂时糊」，不是「还没加载」。
          //
          // 退几级都只是同一次 drawImage，成本可以忽略；找不到才画占位块。
          //
          // 退 4 级而不是 3 级：数据源在 z19 整片没覆盖时，z18 也可能没有，
          // 用户要的是「能看就行」，不是「数据源上限一到就整片空白」。
          let painted = false;
          for (let k = 1; k <= 4 && tileZ - k >= 0; k++) {
            const img = cache.peek(provider, tileZ - k, tx >> k, ty >> k, 'base');
            if (img === null) continue;
            const sub = TILE_SIZE >> k;
            const mask = (1 << k) - 1;
            ctx.drawImage(
              img,
              (tx & mask) * sub,
              (ty & mask) * sub,
              sub,
              sub,
              Math.floor(dx),
              Math.floor(dy),
              Math.ceil(tileCss),
              Math.ceil(tileCss)
            );
            painted = true;
            break;
          }
          if (!painted) {
            // 父层也还没解码好。**主动去要一张** ——
            // 这一格上游已经明确说了「此处没数据」（gcsd 回 404，proto/tiles.md §2.1），
            // 父层是唯一能显示的东西；干等着它自己飘进缓存，冷启动第一屏就是满屏占位块。
            //
            // 走 get() 不会重复下载：条目已在队列或下载中时它直接返回 undefined
            // （见 tiles.ts 的 get 头部）。优先级 +40 = 父层排在当前视野的正片后面。
            for (let k = 1; k <= 4 && tileZ - k >= 0; k++) {
              cache.get(provider, tileZ - k, tx >> k, ty >> k, 'base', Math.min(pri + 40, 127));
            }
            ctx.fillStyle = COLOR_TILE_PENDING;
            ctx.fillRect(Math.floor(dx), Math.floor(dy), Math.ceil(tileCss), Math.ceil(tileCss));
          }
          continue;
        }
        // 缩放级别为整数时 tileCss 恰好是 256：这时**不要 +1**。
        // 原来的 `Math.ceil(tileCss) + 1` 是为了盖住相邻瓦片的缝，
        // 但代价是每个瓦片都被缩放 257/256 —— 20 个瓦片就是 20 次重采样。
        // 实测（见 docs/PROGRESS.md）：整数级别下走 1:1 拷贝，CPU 明显下降。
        const w = exactTile ? tileCssInt : Math.ceil(tileCss) + 1;
        ctx.drawImage(entry.img, Math.floor(dx), Math.floor(dy), w, w);
        // 混合图：叠加层（透明注记）画在底图之上。没就绪就跳过，不等待。
        if (provider.overlayTemplate) {
          // 叠加层永远比底图晚一步：底图没有的话，注记画上去也没意义
          const ov = cache.get(provider, tileZ, tx, ty, 'overlay', pri + 1);
          if (ov?.img) {
            ctx.drawImage(ov.img, Math.floor(dx), Math.floor(dy), w, w);
          }
        }
        drawn++;
      }
    }
    if (pf.length > 0) cache.requestPrefetch(provider.id, tileZ, pf);
    cache.tick(now);

    // ---- 轨迹 ----
    let trackPoints = 0;
    if (trackVisible && track.count > 1) {
      ensureTrackProjection(tileZ);
      ctx.beginPath();
      let started = false;
      for (let i = 0; i < track.count; i++) {
        const idx = track.indexAt(i);
        const sx = (track.x[idx] - left) * sc;
        const sy = (track.y[idx] - top) * sc;
        if (!Number.isFinite(sx) || !Number.isFinite(sy)) continue;
        if (!started) {
          ctx.moveTo(sx, sy);
          started = true;
        } else {
          ctx.lineTo(sx, sy);
        }
      }
      if (started) {
        ctx.lineJoin = 'round';
        ctx.strokeStyle = COLOR_TRACK;
        ctx.lineWidth = 1.5;
        ctx.stroke();
      }
      trackPoints = track.count;
    }

    // ---- 日志航迹（打开日志后画的"那天飞过的路"）----
    if (logTrackVisible && logTrack.count > 1) {
      ensureLogTrackProjection(tileZ);
      ctx.beginPath();
      let started = false;
      for (let i = 0; i < logTrack.count; i++) {
        const sx = (logTrackWorldX[i]! - left) * sc;
        const sy = (logTrackWorldY[i]! - top) * sc;
        if (!Number.isFinite(sx) || !Number.isFinite(sy)) continue;
        if (!started) {
          ctx.moveTo(sx, sy);
          started = true;
        } else {
          ctx.lineTo(sx, sy);
        }
      }
      if (started) {
        ctx.strokeStyle = COLOR_LOG_TRACK;
        ctx.lineWidth = 2;
        ctx.setLineDash([6, 4]);
        ctx.stroke();
        ctx.setLineDash([]);
      }
      // 起点（绿）/ 终点（红）：第一眼要回答"从哪儿起飞、停在哪儿"
      const marks: [number, string][] = [
        [0, '#35d07f'],
        [logTrack.count - 1, '#ff6b6b']
      ];
      for (const m of marks) {
        const sx = (logTrackWorldX[m[0]]! - left) * sc;
        const sy = (logTrackWorldY[m[0]]! - top) * sc;
        if (!Number.isFinite(sx) || !Number.isFinite(sy)) continue;
        ctx.fillStyle = m[1];
        ctx.beginPath();
        ctx.arc(sx, sy, 4, 0, Math.PI * 2);
        ctx.fill();
      }
    }

    // ---- 曲线游标（时间联动）：白圈 + 中心点 ----
    if (Number.isFinite(logCursor.lat) && Number.isFinite(logCursor.lon)) {
      projectWorld(logCursor.lat, logCursor.lon, tileZ, tmpWorld);
      const cx = (tmpWorld.x - left) * sc;
      const cy = (tmpWorld.y - top) * sc;
      if (Number.isFinite(cx) && Number.isFinite(cy)) {
        ctx.beginPath();
        ctx.arc(cx, cy, 6, 0, Math.PI * 2);
        ctx.strokeStyle = '#ffffff';
        ctx.lineWidth = 2;
        ctx.stroke();
        ctx.beginPath();
        ctx.arc(cx, cy, 2.5, 0, Math.PI * 2);
        ctx.fillStyle = '#ffffff';
        ctx.fill();
      }
    }

    // ---- 航点 ----
    // 1000+ 航点要跑满 30 fps，所以这里刻意用 fillRect 而不是逐个 path + arc：
    // arc 每次要建弧线段，1000 个就是 1000 次路径构建，实测会掉到 20 fps 以下。
    let visibleWp = 0;
    if (waypointCount > 0) {
      ensureWaypointProjection(tileZ);
      ctx.fillStyle = COLOR_WAYPOINT;
      const s = 4;
      for (let i = 0; i < waypointCount; i++) {
        const sx = (wpWorldX[i] - left) * sc;
        const sy = (wpWorldY[i] - top) * sc;
        if (sx < -8 || sy < -8 || sx > cssW + 8 || sy > cssH + 8) continue;
        ctx.fillRect(sx - s / 2, sy - s / 2, s, s);
        visibleWp++;
      }
    }

    // ---- 飞机 ----
    if (hasAircraft) {
      projectWorld(aircraftWgs.lat, aircraftWgs.lon, tileZ, tmpWorld);
      const ax = (tmpWorld.x - left) * sc;
      const ay = (tmpWorld.y - top) * sc;
      // 视野外时贴边画一个指示箭头，避免"飞机不见了"
      const clampedX = Math.max(10, Math.min(cssW - 10, ax));
      const clampedY = Math.max(10, Math.min(cssH - 10, ay));
      const offscreen = clampedX !== ax || clampedY !== ay;

      ctx.save();
      ctx.translate(clampedX, clampedY);
      // yaw 是 0=正北，画布 0 度朝上，所以直接旋转 yaw
      ctx.rotate((aircraftYaw * Math.PI) / 180);
      ctx.beginPath();
      ctx.moveTo(0, -12);
      ctx.lineTo(8, 10);
      ctx.lineTo(0, 5);
      ctx.lineTo(-8, 10);
      ctx.closePath();
      ctx.fillStyle = COLOR_AIRCRAFT;
      ctx.fill();
      ctx.strokeStyle = offscreen ? COLOR_WAYPOINT : COLOR_TRACK;
      ctx.lineWidth = 1.5;
      ctx.stroke();
      ctx.restore();

      // 航迹环（无数据时也画，给用户一个"这就是你"的锚点）
      ctx.beginPath();
      ctx.arc(clampedX, clampedY, 16, 0, Math.PI * 2);
      ctx.strokeStyle = 'rgba(53,208,127,0.35)';
      ctx.lineWidth = 1;
      ctx.stroke();
    }

    // ---- 左下角叠加信息 ----
    ctx.font = '11px ui-monospace, SFMono-Regular, Menlo, monospace';
    ctx.textAlign = 'left';
    ctx.textBaseline = 'bottom';
    // 左下角整块垫一层半透明底：地图瓦片是浅色，不垫底文字基本看不见
    ctx.fillStyle = 'rgba(6,9,13,0.62)';
    ctx.fillRect(0, cssH - 42, Math.min(cssW, 320), 42);
    ctx.fillStyle = COLOR_DIM;

    // 比例尺：tileZ 级下 1 世界像素多少米
    const metersPerWorldPx = (40075016.686 * Math.cos((centerWgs.lat * Math.PI) / 180)) / (TILE_SIZE * 2 ** tileZ);
    const metersPerCssPx = metersPerWorldPx * worldPerCssAt(tileZ);
    const barMeters = niceScale(metersPerCssPx * 80);
    const barPx = barMeters / metersPerCssPx;

    ctx.strokeStyle = COLOR_TEXT;
    ctx.lineWidth = 1;
    ctx.beginPath();
    ctx.moveTo(10, cssH - 26);
    ctx.lineTo(10 + barPx, cssH - 26);
    ctx.moveTo(10, cssH - 30);
    ctx.lineTo(10, cssH - 22);
    ctx.moveTo(10 + barPx, cssH - 30);
    ctx.lineTo(10 + barPx, cssH - 22);
    ctx.stroke();
    ctx.fillStyle = COLOR_TEXT;
    ctx.fillText(barMeters >= 1000 ? barMeters / 1000 + ' km' : barMeters + ' m', 10, cssH - 30);

    // 坐标系标签：必须显眼，否则用户不知道自己在看谁的坐标
    ctx.fillStyle = provider.crs === 'WGS84' ? COLOR_TRACK : COLOR_WAYPOINT;
    ctx.font = 'bold 12px ui-monospace, SFMono-Regular, Menlo, monospace';
    // 窄屏（手机横屏，画布 < 700 px）只留坐标系与跟随状态：
    // provider.name 形如「高德地图 路网瓦片 (webrd)」，在这个宽度里会顶到右边那串数字上。
    ctx.fillText(
      cssW < 700
        ? provider.crs + (follow ? tr('full.full-studio.map.following') : '')
        : provider.name + ' · ' + provider.crs + (follow ? tr('full.full-studio.map.following') : ''),
      10,
      cssH - 8
    );

    /*
     * 诊断行（右下角）。瓦片只铺了一半时靠它一眼看出是哪一环错的：
     *   css 视口尺寸 —— canvas 位图尺寸 —— dpr —— zoom+extraZ→实际 tileZ —— sc
     * 正常应该是「cv = css × dpr」，且 sc = 2^(zoom+extraZ-tileZ) / worldPerCss。
     * 若 cv 与 css×dpr 不符，那是 resize 没被触发；若 sc 与后面几个数推不出来，
     * 那是 recomputeScale 与 tileZoom 用了不同的 dpr。
     */
    // **只在 ?mapdiag=1 时画**：这行是"瓦片铺了一半"时的排查工具，
    // 常驻在右下角会和 AI / 设置两个浮钮压在一起，两块字互相糊住。
    if (typeof location !== 'undefined' && location.search.includes('mapdiag')) {
      const dTz = tileZoom();
      const dSc = Math.pow(2, zoom + extraZ - dTz) / worldPerCss;
      ctx.textAlign = 'right';
      ctx.font = '10px ui-monospace, SFMono-Regular, Menlo, monospace';
      ctx.fillStyle = COLOR_DIM;
      ctx.fillText(
        'css ' +
          cssW +
          '×' +
          cssH +
          '  cv ' +
          canvas.width +
          '×' +
          canvas.height +
          '  dpr ' +
          dpr +
          '  z' +
          zoom +
          '+' +
          extraZ +
          '→' +
          dTz +
          '  sc ' +
          dSc.toFixed(2),
        cssW - 10,
        cssH - 8
      );
      ctx.textAlign = 'left';
    }

    // RTK 标记的**文字伴随**：点位可能只有几个像素、又可能恰好在视野外，
    // 光靠三角/圆圈容易被当成噪点。有坐标就写一行出来，让人能确认数据到了。
    if (rtkBase !== null || rtkGga !== null) {
      const parts: string[] = [];
      if (rtkBase !== null)
        parts.push(tr('full.full-studio.map.baseStation') + rtkBase.lat.toFixed(5) + ',' + rtkBase.lon.toFixed(5));
      if (rtkGga !== null) parts.push('○ GGA ' + rtkGga.lat.toFixed(5) + ',' + rtkGga.lon.toFixed(5));
      // 两个标记之间的距离：改造数适用性的直观指标（几百米=正对你这一片）
      if (rtkBase !== null && rtkGga !== null) {
        const R = 6371000;
        const dLat = ((rtkGga.lat - rtkBase.lat) * Math.PI) / 180;
        const dLon = ((rtkGga.lon - rtkBase.lon) * Math.PI) / 180;
        const a =
          Math.sin(dLat / 2) ** 2 +
          Math.cos((rtkBase.lat * Math.PI) / 180) * Math.cos((rtkGga.lat * Math.PI) / 180) * Math.sin(dLon / 2) ** 2;
        const d = 2 * R * Math.asin(Math.sqrt(a));
        parts.push(
          d < 1000
            ? tr('full.full-studio.map.distance') + d.toFixed(0) + ' m'
            : tr('full.full-studio.map.distance') + (d / 1000).toFixed(1) + ' km'
        );
      }
      ctx.textAlign = 'left';
      ctx.fillStyle = '#f0b429';
      ctx.font = '11px ui-monospace, SFMono-Regular, Menlo, monospace';
      ctx.fillText(parts.join('   '), 10, cssH - 24);
    }

    if (handle?.editor?.kind !== 'survey') drawMission(tileZ, left, top, sc);
    const layers = handle?.layers;
    if (layers?.fence) drawPlan(layers.fence, tileZ, left, top, sc);
    if (layers?.rally) drawPlan(layers.rally, tileZ, left, top, sc);
    const survey = handle?.editor?.preview;
    if (survey?.length) {
      ctx.save();
      ctx.beginPath();
      for (const p of survey) {
        projectWorld(p.lat, p.lon, tileZ, wpScr);
        ctx.lineTo((wpScr.x - left) * sc, (wpScr.y - top) * sc);
      }
      ctx.strokeStyle = '#09202c';
      ctx.lineWidth = 4;
      ctx.stroke();
      ctx.strokeStyle = '#6bf6c4';
      ctx.lineWidth = 2;
      ctx.stroke();
      ctx.restore();
    }
    drawRuler(tileZ, left, top, sc);
    if (handle?.editor) drawPlan(handle.editor, tileZ, left, top, sc);
    drawRoiMarker(tileZ, left, top, sc);
    if (profileLeg.length > 1) {
      ctx.save();
      ctx.beginPath();
      for (const [i, point] of profileLeg.entries()) {
        projectWorld(point.lat, point.lon, tileZ, wpScr);
        const x = (wpScr.x - left) * sc;
        const y = (wpScr.y - top) * sc;
        if (i === 0) ctx.moveTo(x, y);
        else ctx.lineTo(x, y);
      }
      ctx.strokeStyle = '#58efff';
      ctx.lineWidth = 4;
      ctx.stroke();
      ctx.restore();
    }
    if (profilePoint) {
      projectWorld(profilePoint.lat, profilePoint.lon, tileZ, wpScr);
      ctx.save();
      ctx.beginPath();
      ctx.arc((wpScr.x - left) * sc, (wpScr.y - top) * sc, 7, 0, Math.PI * 2);
      ctx.fillStyle = '#0d273a';
      ctx.fill();
      ctx.lineWidth = 3;
      ctx.strokeStyle = '#58efff';
      ctx.stroke();
      ctx.restore();
    }
    drawFence(tileZ, left, top, sc, metersPerCssPx);

    // 境外 + GCJ-02 图源：高德在境外返回的是纯色空白瓦片（docs/PROVIDERS.md §3 实测），
    // 不提示的话用户只会看到白茫茫一片，以为是渲染坏了。
    if (provider.crs !== 'WGS84' && outOfChina(centerWgs.lat, centerWgs.lon)) {
      const msg = tr('full.full-studio.map.thisTileSourceHasNo');
      ctx.font = 'bold 12px ui-monospace, SFMono-Regular, Menlo, monospace';
      const tw = ctx.measureText(msg).width;
      ctx.fillStyle = 'rgba(255,176,32,0.94)';
      ctx.fillRect((cssW - tw) / 2 - 10, cssH / 2 + 34, tw + 20, 24);
      ctx.fillStyle = '#1a1205';
      ctx.textAlign = 'center';
      ctx.textBaseline = 'middle';
      ctx.fillText(msg, cssW / 2, cssH / 2 + 46);
      ctx.textBaseline = 'bottom';
    }

    // 缩放级别（右上）
    ctx.textAlign = 'right';
    ctx.fillStyle = COLOR_DIM;
    ctx.font = '11px ui-monospace, SFMono-Regular, Menlo, monospace';
    // 窄屏只留高度：z/tile 是排障用的，手机上一屏就这么点地方，先让位给有用的数
    ctx.fillText(
      cssW < 700
        ? 'alt ' + (hasAircraft ? v[F_ALT_REL].toFixed(0) + 'm' : '—')
        : 'z' + zoom + ' (tile ' + tileZ + ')  alt ' + (hasAircraft ? v[F_ALT_REL].toFixed(0) + 'm' : '—'),
      cssW - 10,
      cssH - 8
    );

    // 写回统计（同一个对象，零分配）
    stats.fps = fps;
    // ---- RTK 标记：基准站 + 当前上报的 GGA 位置 ----
    //
    // GGA 一定要画：走 IP 兜底时它和飞机差几十公里，光看数字没概念。
    // 基准站坐标来自 RTCM 1005，解析不出来时就不画（不画比画错好）。
    const markRtk = (lat: number, lon: number, kind: 'base' | 'gga', label: string) => {
      projectWorld(lat, lon, tileZ, wpScr);
      const x = (wpScr.x - left) * sc;
      const y = (wpScr.y - top) * sc;
      // 视野外就别画了（否则会在画布边缘糊出一条残影）
      if (x < -40 || y < -40 || x > cssW + 40 || y > cssH + 40) return;
      ctx.save();
      // **显式复位画布状态**：这段代码排在所有绘制之后，前面的轨迹/围栏/航点
      // 用过虚线、透明度、线宽。不重置的话，标记会继承成「几乎看不见」。
      ctx.setLineDash([]);
      ctx.globalAlpha = 1;
      ctx.textAlign = 'left';
      ctx.textBaseline = 'middle';

      // 深色衬底圆：卫星影像上红色三角本身对比度不够，垫一层半透明黑底就稳了
      ctx.beginPath();
      ctx.arc(x, y, 10, 0, Math.PI * 2);
      ctx.fillStyle = 'rgba(0,0,0,0.5)';
      ctx.fill();

      if (kind === 'base') {
        // 基准站：向上指的实心三角（天线符号的简化）
        ctx.beginPath();
        ctx.moveTo(x, y - 8);
        ctx.lineTo(x + 7, y + 5);
        ctx.lineTo(x - 7, y + 5);
        ctx.closePath();
        ctx.fillStyle = '#ff4d4d';
        ctx.fill();
        ctx.lineWidth = 1.5;
        ctx.strokeStyle = '#ffffff';
        ctx.stroke();
      } else {
        // GGA 上报点：黄色空心圆（「告诉 caster 我在这儿」的位置，不是飞机位置）
        ctx.beginPath();
        ctx.arc(x, y, 6, 0, Math.PI * 2);
        ctx.lineWidth = 2.5;
        ctx.strokeStyle = '#ffd400';
        ctx.stroke();
      }

      // 不再在图元旁边贴文字：它会盖住地物，而且两个标记靠得近时互相打架。
      // 坐标统一写到画布底部那一行（见下方图例），要认标记就看颜色形状：
      // 红三角 = 基准站，黄圆环 = GGA 上报点。
      ctx.restore();
      void label;
    };
    if (rtkBase !== null) {
      markRtk(rtkBase.lat, rtkBase.lon, 'base', tr('full.full-studio.map.rtkBase'));
    }
    if (rtkGga !== null) {
      const tag =
        rtkGga.source === 'ip'
          ? tr('full.full-studio.map.ggaIpEstimate')
          : rtkGga.source === 'manual'
            ? tr('full.full-studio.map.ggaManual')
            : 'GGA';
      markRtk(rtkGga.lat, rtkGga.lon, 'gga', tag);
    }

    // ---- 空中交通目标：青色菱形 + 呼号/高度标签 ----
    // 与飞机、航点、RTK 标记都不同色，避免混淆；视野外不画，避免边缘残影。
    if (trafficVisible) {
      ctx.textAlign = 'left';
      ctx.textBaseline = 'middle';
      for (const t of trafficMarks) {
        if (!Number.isFinite(t.lat) || !Number.isFinite(t.lon)) continue;
        projectWorld(t.lat, t.lon, tileZ, wpScr);
        const tx = (wpScr.x - left) * sc;
        const ty = (wpScr.y - top) * sc;
        if (tx < -40 || ty < -40 || tx > cssW + 40 || ty > cssH + 40) continue;
        ctx.save();
        ctx.setLineDash([]);
        ctx.globalAlpha = 1;
        // 深色衬底圆，保证在亮色底图上也能看清
        ctx.beginPath();
        ctx.arc(tx, ty, 9, 0, Math.PI * 2);
        ctx.fillStyle = 'rgba(0,0,0,0.55)';
        ctx.fill();
        // 菱形（交通目标统一形状，与 RTK 三角/圆区分）
        ctx.beginPath();
        ctx.moveTo(tx, ty - 6);
        ctx.lineTo(tx + 6, ty);
        ctx.lineTo(tx, ty + 6);
        ctx.lineTo(tx - 6, ty);
        ctx.closePath();
        ctx.fillStyle = '#00e5c0';
        ctx.fill();
        ctx.lineWidth = 1;
        ctx.strokeStyle = '#ffffff';
        ctx.stroke();
        // 标签：呼号 + 相对高度（能一眼看出谁在上下）
        const tag = t.label + (t.height !== null ? ' ' + t.height.toFixed(0) + 'm' : '');
        ctx.font = '10px ui-monospace, monospace';
        const tw = ctx.measureText(tag).width;
        ctx.fillStyle = 'rgba(0,0,0,0.6)';
        ctx.fillRect(tx + 8, ty - 7, tw + 6, 14);
        ctx.fillStyle = '#b8fff0';
        ctx.fillText(tag, tx + 11, ty);
        ctx.restore();
      }
    }

    stats.zoom = zoom;
    stats.tileZ = tileZ;
    stats.follow = follow;
    stats.waypoints = waypointCount;
    stats.trackPoints = trackPoints;
    stats.drawnTiles = drawn;

    /*
     * 排查用：把这一帧的几何数字写进 document.title。
     *
     * 为什么是 title：浏览器无头模式只能 --dump-dom 拿到 DOM，而 canvas 里画的东西
     * 抓不到；title 是唯一能被脚本读到、又不污染画面的位置。只在 URL 带
     * ?mapdiag=1 时写，平时不打扰用户。
     */
    if (typeof location !== 'undefined' && location.search.includes('mapdiag')) {
      document.title =
        'MAP css' +
        cssW +
        'x' +
        cssH +
        ' cv' +
        canvas.width +
        'x' +
        canvas.height +
        ' dpr' +
        dpr +
        ' z' +
        zoom +
        '+' +
        extraZ +
        '>' +
        tileZ +
        ' sc' +
        sc.toFixed(3) +
        ' tx' +
        tx0 +
        '..' +
        tx1 +
        ' ty' +
        ty0 +
        '..' +
        ty1 +
        ' drawn' +
        drawn +
        ' win' +
        window.innerWidth +
        ' body' +
        document.body.scrollWidth +
        ' cw' +
        (canvas.parentElement?.clientWidth ?? -1);
    }
    stats.visibleWaypoints = visibleWp;
    // 渲染层视角：标记有没有坐标。排查「面板显示有、地图没画」时看这个字段，
    // 能立刻区分「渲染层没收到」和「收到了但画不出来」。
    (stats as unknown as Record<string, unknown>).rtkMarks =
      (rtkBase !== null ? 'base' : '') + (rtkGga !== null ? '+gga' : '') || 'none';
    const ts = cache.stats;
    stats.tiles.ready = ts.ready;
    stats.tiles.pending = ts.pending;
    stats.tiles.failed = ts.failed;
    stats.tiles.cached = ts.cached;
    stats.tiles.requests = ts.requests;

    markClean();
  }

  // -------------------------------------------------------------------------
  // 交互：拖拽 / 滚轮 / 双指 / 双击复位
  // -------------------------------------------------------------------------

  const pointers = new Map<number, { x: number; y: number }>();
  let pinchStartDist = 0;
  let pinchStartZoom = 0;
  let dragging = false;
  // ROI 选点：按下到抬起移动不超过阈值才算“点击”，拖动仍然平移地图。
  let roiTapCandidate = false;
  let roiTapPointerId = -1;
  let roiTapStartX = 0;
  let roiTapStartY = 0;
  const ROI_TAP_SLOP_PX = 5;

  /**
   * 视觉 px → 布局 px 的比例（= WebView2 页面缩放，125% 时是 1.25）。
   *
   * **只用来把回传给 DOM 的坐标折回布局 px**（`style.left/top` 的单位），
   * 不能再拿它换算地理坐标 —— 那是上一版的错：
   *
   *   绘制坐标系 = `cssW × cssH` = `getBoundingClientRect()` 的尺寸（含缩放），
   *   而 `offsetWidth` 是未缩放的布局尺寸。125% 下 canvas 是
   *   `offsetWidth=668 / rect.width=835.4`；把点击点除以 1.25 得到"布局 px"，
   *   再和 `cssW=835` 相减，等于凭空往左上挪了 84 px ——
   *   实测点画布正中算出的经纬度偏到西北 167 个世界像素（约 180 m），
   *   表现就是「点 A，飞到 A 西北二百米」。
   */
  function layoutScale(): number {
    const ow = canvas.offsetWidth || 0;
    if (ow <= 0) return 1;
    const s = canvas.getBoundingClientRect().width / ow;
    return s > 0.2 && s < 5 ? s : 1;
  }

  /**
   * 事件坐标 → **相对 canvas 的视觉 CSS px**，即 `cssW/cssH` 与投影用的同一空间。
   *
   * `drawFrame` 里是 `ctx.setTransform(dpr, …)`，绘制坐标就是 rect 尺寸；
   * 所以这里**必须是 rect 差值，不能再除以 layoutScale**。
   */
  function localXY(ev: { clientX: number; clientY: number }): { x: number; y: number } {
    const r = canvas.getBoundingClientRect();
    return { x: ev.clientX - r.left, y: ev.clientY - r.top };
  }

  /**
   * 指定 tileZ 下，1 个视觉 CSS px 对应多少世界像素。
   *
   * 绘制时 sc = 2^(zoom+extraZ-tileZ) / worldPerCss，所以 1 CSS px = 1/sc 世界像素
   * = worldPerCss · 2^(tileZ-(zoom+extraZ))。当图源 maxZoom 把 tileZ 截断时
   * （tileZ < zoom+extraZ，瓦片被放大绘制），这个值**小于** worldPerCss；
   * 若仍用常数 worldPerCss，屏幕↔世界换算会差 2 的幂次，表现为滚轮缩放
   * 不钉在光标、拖动地图跟不上指针、比例尺偏大。
   */
  function worldPerCssAt(tileZ: number): number {
    return worldPerCss * Math.pow(2, tileZ - (zoom + extraZ));
  }

  function screenToWorld(sx: number, sy: number, tileZ: number): { x: number; y: number } {
    const c = wgs84ToProvider(centerWgs.lat, centerWgs.lon, provider.crs);
    const cw = lonLatToWorldPx(c.lat, c.lon, tileZ);
    const perCss = worldPerCssAt(tileZ);
    return {
      x: cw.x + (sx - cssW / 2) * perCss,
      y: cw.y + (sy - cssH / 2) * perCss
    };
  }

  /** 用户手动移动后通知外部（节流交给调用方，这里只管发） */
  function emitView(): void {
    options.onViewChange?.(centerWgs.lat, centerWgs.lon, zoom);
  }

  function setCenterFromWorld(wx: number, wy: number, tileZ: number): void {
    const ll = worldPxToLonLat(wx, wy, tileZ);
    // 世界像素是 provider 坐标系下的，转回 WGS84 再存
    const w = providerToWgs84Local(ll.lat, ll.lon);
    centerWgs.lat = w.lat;
    centerWgs.lon = w.lon;
  }

  function providerToWgs84Local(lat: number, lon: number): { lat: number; lon: number } {
    if (provider.crs === 'WGS84') return { lat, lon };
    // 只有 GCJ-02 会出现在当前 provider 表里；反向用迭代（geo.ts 里已单测 < 1 m）
    return gcj02ToWgs84(lat, lon);
  }

  /** 屏幕 → WGS84。拖动/双击用，属于低频交互，允许一次小对象分配 */
  function screenToWgs(sx: number, sy: number): { lat: number; lon: number } {
    const tileZ = tileZoom();
    const w = screenToWorld(sx, sy, tileZ);
    const ll = worldPxToLonLat(w.x, w.y, tileZ);
    return providerToWgs84Local(ll.lat, ll.lon);
  }

  function onPointerDown(ev: PointerEvent): void {
    canvas.setPointerCapture(ev.pointerId);
    const { x: localX, y: localY } = localXY(ev);
    pointers.set(ev.pointerId, { x: localX, y: localY });
    splitTap = 0;

    // ROI 选点模式下单击优先用于放 ROI，不允许顺带拖动/选中旧航点；拖动仍是平移地图。
    roiTapCandidate = false;
    resizing = false;
    if (pointers.size > 1) planDrag = -1;
    if (handle?.editor && pointers.size === 1 && ev.button === 0) {
      if (
        handle.editor.radius != null &&
        circle &&
        Math.abs(Math.hypot(localX - circle.cx, localY - circle.cy) - circle.rPx) < 15
      ) {
        resizing = true;
        dragging = false;
        return;
      }
      firstMove = true;
      planDrag = handle.editor.radius == null ? hitPlan(localX, localY) : -1;
      if (planDrag >= 0) {
        dragging = false;
        return;
      }
    }
    if ((roiPickEnabled || handle?.editor) && pointers.size === 1 && ev.button === 0) {
      roiTapCandidate = true;
      roiTapPointerId = ev.pointerId;
      roiTapStartX = localX;
      roiTapStartY = localY;
    }
    // 编辑开启时先做航点命中：命中就进"拖航点"，不能再让地图跟着平移
    if (editEnabled && pointers.size === 1 && !roiPickEnabled && !handle?.editor && ev.button === 0) {
      const hit = hitMission(localX, localY);
      if (hit > 0) {
        dragSeq = hit;
        dragStart = true;
        selectedSeq = hit;
        handle?.onSelectWaypoint?.(hit);
        dragging = false;
        return;
      }
      for (const [seq, mark] of splitMarks) {
        if (Math.hypot(mark.x - localX, mark.y - localY) <= 12) {
          splitTap = seq;
          dragging = false;
          return;
        }
      }
    }

    if (pointers.size === 1) {
      dragging = true;
      follow = false; // 用户开始操作就退出跟随，双击或按钮复位
    } else if (pointers.size === 2) {
      roiTapCandidate = false;
      const it = pointers.values();
      const a = it.next().value as { x: number; y: number };
      const b = it.next().value as { x: number; y: number };
      pinchStartDist = Math.hypot(a.x - b.x, a.y - b.y);
      pinchStartZoom = zoom;
      dragging = false;
    }
  }

  function onPointerMove(ev: PointerEvent): void {
    const prev = pointers.get(ev.pointerId);
    if (prev === undefined) return;
    const { x: nx, y: ny } = localXY(ev);
    if (
      roiTapCandidate &&
      ev.pointerId === roiTapPointerId &&
      Math.hypot(nx - roiTapStartX, ny - roiTapStartY) > ROI_TAP_SLOP_PX
    ) {
      roiTapCandidate = false;
    }

    if (splitTap && Math.hypot(nx - prev.x, ny - prev.y) > ROI_TAP_SLOP_PX) {
      splitTap = 0;
      dragging = true;
      follow = false;
    }
    if (splitTap) return;
    if (resizing && circle && pointers.size === 1) {
      handle?.editor?.resize?.(Math.hypot(nx - circle.cx, ny - circle.cy) * circle.mPerCss);
      return;
    }
    if (planDrag >= 0 && handle?.editor && pointers.size === 1) {
      const w = screenToWgs(nx, ny);
      if (!handle.editor.busy) {
        handle.editor.move(planDrag, w.lat, w.lon, firstMove);
        firstMove = false;
      }
      return;
    }
    if (dragSeq > 0 && pointers.size === 1) {
      // 拖动航点：屏幕坐标反投影回经纬度，交给面板更新数据
      const w = screenToWgs(nx, ny);
      handle?.onMoveWaypoint?.(dragSeq, w.lat, w.lon, dragStart);
      dragStart = false;
      prev.x = nx;
      prev.y = ny;
      return;
    }

    if (pointers.size === 1 && dragging) {
      const dx = nx - prev.x;
      const dy = ny - prev.y;
      const tileZ = tileZoom();
      const c = wgs84ToProvider(centerWgs.lat, centerWgs.lon, provider.crs);
      const cw = lonLatToWorldPx(c.lat, c.lon, tileZ);
      const perCss = worldPerCssAt(tileZ);
      setCenterFromWorld(cw.x - dx * perCss, cw.y - dy * perCss, tileZ);
    } else if (pointers.size === 2) {
      prev.x = nx;
      prev.y = ny;
      const it = pointers.values();
      const a = it.next().value as { x: number; y: number };
      const b = it.next().value as { x: number; y: number };
      const dist = Math.hypot(a.x - b.x, a.y - b.y);
      if (pinchStartDist > 0) {
        const ratio = dist / pinchStartDist;
        const next = Math.round(pinchStartZoom + Math.log2(ratio));
        if (next !== zoom) {
          zoom = Math.max(MIN_ZOOM, Math.min(MAX_ZOOM - extraZ, next));
        }
      }
      return;
    }
    prev.x = nx;
    prev.y = ny;
  }

  function onPointerUp(ev: PointerEvent): void {
    const wasDragging = pointers.size === 1 && dragging;
    // 必须在 delete 之前判断：只有单指、primary、没超阈值、正常抬起才算选点。
    const isRoiTap =
      ev.type === 'pointerup' && roiTapCandidate && ev.pointerId === roiTapPointerId && pointers.size === 1;
    if (ev.pointerId === roiTapPointerId) {
      roiTapCandidate = false;
      roiTapPointerId = -1;
    }
    const split = splitTap;
    splitTap = 0;
    pointers.delete(ev.pointerId);
    // 拖动/捏合结束才发：拖动过程中每帧都发会把 localStorage 写成漏斗
    if (wasDragging) emitView();
    if (dragSeq > 0 && pointers.size === 0) dragSeq = 0;
    if (pointers.size === 0) dragging = false;
    if (pointers.size === 1) {
      dragging = true;
      pinchStartDist = 0;
    }
    if (canvas.hasPointerCapture(ev.pointerId)) canvas.releasePointerCapture(ev.pointerId);
    planDrag = -1;
    resizing = false;
    if (split && ev.type === 'pointerup' && editEnabled && !roiPickEnabled && !handle?.editor) {
      const mark = splitMarks.get(split);
      const { x, y } = localXY(ev);
      if (mark && Math.hypot(x - mark.x, y - mark.y) <= 12) {
        const p = screenToWgs(mark.x, mark.y);
        handle?.onSplitLeg?.(split, p.lat, p.lon);
      }
      return;
    }
    if (isRoiTap && handle?.editor) {
      const { x, y } = localXY(ev);
      const w = screenToWgs(x, y);
      if (handle.editor.radius != null) {
        if (circle) handle.editor.resize?.(Math.hypot(x - circle.cx, y - circle.cy) * circle.mPerCss);
      } else if (hitPlan(x, y) < 0) handle.editor.add(w.lat, w.lon);
      return;
    }
    if (isRoiTap && roiPickEnabled) {
      const { x, y } = localXY(ev);
      const w = screenToWgs(x, y);
      handle?.onRoiPick?.(w.lat, w.lon);
    }
  }

  function onWheel(ev: WheelEvent): void {
    ev.preventDefault();
    const { x: mx, y: my } = localXY(ev);
    // 锚点：缩放前光标下的 WGS84 位置。必须用**实际渲染的 tileZoom()** 与它对应
    // 的世界像素比例（见 worldPerCssAt）；此前直接传 zoom+extraZ 与常数
    // worldPerCss，在瓦片级别被图源 maxZoom 截断后锚点会算错，缩放便不再以鼠标为中心。
    const oldTileZ = tileZoom();
    const before = screenToWorld(mx, my, oldTileZ);
    const anchor = worldPxToLonLat(before.x, before.y, oldTileZ);

    const step = ev.deltaY > 0 ? -1 : 1;
    const nextZoom = Math.max(MIN_ZOOM, Math.min(MAX_ZOOM - extraZ, zoom + step));
    if (nextZoom === zoom) return;
    zoom = nextZoom;
    follow = false;

    // 缩放后在新 tileZ 下重新投影锚点，再反推中心，使锚点仍落在同一光标像素上。
    const tileZ = tileZoom();
    const w = lonLatToWorldPx(anchor.lat, anchor.lon, tileZ);
    const perCss = worldPerCssAt(tileZ);
    const cwX = w.x - (mx - cssW / 2) * perCss;
    const cwY = w.y - (my - cssH / 2) * perCss;
    setCenterFromWorld(cwX, cwY, tileZ);
    emitView();
  }

  function onDblClick(ev: MouseEvent): void {
    // ROI 工具下的双击只是两次选点（同一位置重复更新），不能额外加航点/重置跟随。
    if (roiPickEnabled || handle?.editor) return;
    if (editEnabled) {
      const { x, y } = localXY(ev);
      // 双击已有航点不新增（避免"想选中结果多出一条"）
      if (hitMission(x, y) > 0) return;
      const w = screenToWgs(x, y);
      // 诊断：这行以前没有任何输出，导致"双击没反应"无法判断是
      // 事件没到 / 坐标算错 / 回调没挂，三者中的哪一个。
      debugLog('dblclick', { x, y, lat: w.lat, lon: w.lon, hasCb: typeof handle?.onAddWaypoint });
      handle?.onAddWaypoint?.(w.lat, w.lon);
      return;
    }
    recenter();
  }

  /** 极轻的诊断日志：只在 window.__gcsMapDebug 打开时输出 */
  function debugLog(tag: string, data: unknown): void {
    const flag = (globalThis as unknown as Record<string, unknown>).__gcsMapDebug;
    if (flag) console.log('[map]', tag, JSON.stringify(data));
  }

  /**
   * 右键。**一个手势两种含义**：
   *
   *   在航点上（且编辑态）-> 删除该航点（原有行为）
   *   在空白处          -> 弹菜单（飞到此处 / 设为 Home / 在此加航点）
   *
   * 为什么合在一个函数里：浏览器的 contextmenu 只有一个事件，
   * 注册两个监听会让「删航点」和「弹菜单」同时发生。
   *
   * 「弹菜单」不要求编辑态——飞到此处是飞行中要用的。
   */
  function onContextMenu(ev: MouseEvent): void {
    ev.preventDefault();
    const { x, y } = localXY(ev);
    const index = handle?.editor ? hitPlan(x, y) : editEnabled ? hitMission(x, y) : -1;
    const w = screenToWgs(x, y);
    // 菜单的 left/top 是布局 px（style 属性单位），而 x/y 是视觉 px —— 折回去
    const s = layoutScale();
    debugLog('contextmenu', { x, y, s, lat: w.lat, lon: w.lon, hasCb: typeof handle?.onContextMenu });
    //
    // **传相对 canvas 的 x/y，不要传 clientX/clientY。**
    //
    // 踩过两轮：
    //   1. 传 x/y + 菜单 `position: absolute` 但祖先不是 canvas 的父容器 → 偏一个容器偏移量；
    //   2. 改传 clientX/Y + `position: fixed` → 在 WebView2 的 ZoomFactor（界面缩放 125%）
    //      下，fixed 的 left/top 会被再乘一次缩放因子，菜单位置 = 点击点 × 1.25，
    //      实测点 (1174,631)、菜单出现在 (1468,789)。
    //
    // 现在的约定：坐标一律相对 canvas，菜单用 absolute 放在 `.cw`（canvas 的父容器，
    // 且 canvas 铺满它）。两边都在**布局 CSS px** 同一坐标系里，跟缩放因子无关。
    handle?.onContextMenu?.(w.lat, w.lon, x / s, y / s, index);
  }

  function fitPoints(lat: Float64Array, lon: Float64Array, n: number, fit: true | 'auto', mask?: Uint8Array): void {
    // 视野跟随：算 bbox 中心 + 逐级试出一个刚好装下的级别
    let minLat = 90;
    let maxLat = -90;
    let minLon = 180;
    let maxLon = -180;
    for (let i = 0; i < n; i++) {
      if (mask && !mask[i]) continue;
      const la = lat[i]!;
      const lo = lon[i]!;
      if (la < minLat) minLat = la;
      if (la > maxLat) maxLat = la;
      if (lo < minLon) minLon = lo;
      if (lo > maxLon) maxLon = lo;
    }
    if (minLat > maxLat || minLon > maxLon) return;
    const midLat = (minLat + maxLat) / 2;
    const midLon = (minLon + maxLon) / 2;
    if (fit === 'auto') {
      // 只在"当前视野里看不到这条航迹"时才挪视野。
      // 判据用米：视口尺寸 = 像素 × 每像素米数（zoom 决定），比经纬度差直观。
      const mPerPx = (40075016.686 * Math.cos((centerWgs.lat * Math.PI) / 180)) / (256 * 2 ** zoom);
      const dxm = (midLon - centerWgs.lon) * 111320 * Math.cos((centerWgs.lat * Math.PI) / 180);
      const dym = (midLat - centerWgs.lat) * 110540;
      const inView = Math.abs(dxm) <= (cssW * mPerPx) / 2 && Math.abs(dym) <= (cssH * mPerPx) / 2;
      if (inView) return;
    }
    centerWgs.lat = midLat;
    centerWgs.lon = midLon;
    let best = MIN_ZOOM;
    for (let z = MAX_ZOOM; z >= MIN_ZOOM; z--) {
      const a = lonLatToWorldPx(minLat, minLon, z);
      const b = lonLatToWorldPx(maxLat, maxLon, z);
      if (Math.abs(b.x - a.x) <= cssW * 0.8 && Math.abs(b.y - a.y) <= cssH * 0.8) {
        best = z;
        break;
      }
    }
    zoom = Math.max(MIN_ZOOM, Math.min(MAX_ZOOM - extraZ, best));
    follow = false;
    options.onViewChange?.(centerWgs.lat, centerWgs.lon, zoom);
  }

  function recenter(): void {
    follow = true;
    if (hasAircraft) {
      centerWgs.lat = aircraftWgs.lat;
      centerWgs.lon = aircraftWgs.lon;
    }
  }

  /**
   * 只回中，不改跟随。
   * 与 recenter 的区别：recenter 被双击地图调用（用户想看飞机，顺手锁定），
   * 而按钮上的「回中」只是把视野挪过去，用户可能马上要自己拖。
   */
  function centerOnAircraft(): void {
    if (!hasAircraft) return;
    centerWgs.lat = aircraftWgs.lat;
    centerWgs.lon = aircraftWgs.lon;
  }

  function start(): void {
    if (running) return;
    running = true;
    resize();
    if (typeof ResizeObserver !== 'undefined') {
      observer = new ResizeObserver(() => resize());
      observer.observe(canvas);
    } else {
      window.addEventListener('resize', resize);
    }
    canvas.addEventListener('pointerdown', onPointerDown);
    canvas.addEventListener('pointermove', onPointerMove);
    canvas.addEventListener('pointerup', onPointerUp);
    canvas.addEventListener('pointercancel', onPointerUp);
    canvas.addEventListener('wheel', onWheel, { passive: false });
    canvas.addEventListener('dblclick', onDblClick);
    // **只注册一次**：这里原来写了两行，右键会触发两遍 —— 编辑态下删航点被删两次，
    // 非编辑态下弹出两个叠在一起的菜单（第二个看起来就像「位置漂了」）。
    canvas.addEventListener('contextmenu', onContextMenu);
    raf = requestAnimationFrame(drawFrame);
  }

  function stop(): void {
    running = false;
    if (raf !== 0) cancelAnimationFrame(raf);
    raf = 0;
    if (observer !== null) {
      observer.disconnect();
      observer = null;
    } else {
      window.removeEventListener('resize', resize);
    }
    canvas.removeEventListener('pointerdown', onPointerDown);
    canvas.removeEventListener('pointermove', onPointerMove);
    canvas.removeEventListener('pointerup', onPointerUp);
    canvas.removeEventListener('pointercancel', onPointerUp);
    canvas.removeEventListener('wheel', onWheel);
    canvas.removeEventListener('dblclick', onDblClick);
    canvas.removeEventListener('contextmenu', onContextMenu);
    cache.dispose();
  }

  let editor: MapHandle['editor'] = null;
  handle = {
    get editor() {
      return editor;
    },
    set editor(value) {
      editor = value;
      circle = null;
      resizing = false;
      planDrag = -1;
      planHits = [];
      roiTapCandidate = false;
      dragSeq = 0;
    },
    start,
    stop,
    resize,
    get fps() {
      return fps;
    },
    get zoom() {
      return zoom;
    },
    get follow() {
      return follow;
    },
    get provider() {
      return provider;
    },
    tileBounds(startX, startY, endX, endY) {
      const start = screenToWorld(startX, startY, 0);
      const end = screenToWorld(endX, endY, 0);
      return [
        Math.min(start.x, end.x) / TILE_SIZE,
        Math.min(start.y, end.y) / TILE_SIZE,
        Math.max(start.x, end.x) / TILE_SIZE,
        Math.max(start.y, end.y) / TILE_SIZE
      ];
    },
    get center() {
      return { lat: centerWgs.lat, lon: centerWgs.lon };
    },
    setProvider(p: Provider) {
      provider = p;
    },
    recenter,
    setFollow(v: boolean) {
      follow = v;
    },
    centerOnAircraft,
    setFence(enabled: boolean, radiusM: number) {
      fenceEnabled = enabled;
      fenceRadiusM = radiusM;
    },
    centerOn(lat: number, lon: number, z?: number) {
      centerWgs.lat = lat;
      centerWgs.lon = lon;
      if (z !== undefined) {
        zoom = Math.max(MIN_ZOOM, Math.min(MAX_ZOOM - extraZ, Math.round(z)));
      }
      // 手动定位就等于放弃跟随，否则下一帧会被飞机位置拉回去
      follow = false;
      emitView();
    },
    setRtkMarks(base, gga) {
      rtkBase = base;
      rtkGga = gga;
    },
    setTrafficMarks(marks, has) {
      trafficMarks = marks;
      trafficVisible = has && marks.length > 0;
    },
    setGuidedTarget(lat: number, lon: number, alt: number, has: boolean, pending = false) {
      guidedHas = has;
      guidedLat = lat;
      guidedLon = lon;
      guidedAlt = alt;
      guidedPending = pending;
    },
    setProfilePoint(point) {
      profilePoint = point;
    },
    setProfileLeg(points) {
      profileLeg = points;
    },
    setRoiMarker(lat: number, lon: number, alt: number, has: boolean) {
      roiHas = has && Number.isFinite(lat) && Number.isFinite(lon) && Number.isFinite(alt);
      roiLat = lat;
      roiLon = lon;
      roiAlt = alt;
    },
    setRoiPickEnabled(v: boolean) {
      roiPickEnabled = v;
      if (!v) {
        roiTapCandidate = false;
        roiTapPointerId = -1;
      }
    },
    setWaypoints(pts: Float32Array, count: number) {
      const n = Math.min(count, MAX_WAYPOINTS);
      waypoints.set(pts.subarray(0, n * 2));
      waypointCount = n;
      wpDirty = true;
    },
    pushWaypoint(lat: number, lon: number) {
      if (waypointCount >= MAX_WAYPOINTS) return;
      waypoints[waypointCount * 2] = lat;
      waypoints[waypointCount * 2 + 1] = lon;
      waypointCount++;
      wpDirty = true;
    },
    tileView,
    retryFailed: () => cache.retryFailed(),
    inBox(x, y, endX, endY) {
      const ids: number[] = [];
      for (let i = 0; i < missionCount; i++) {
        const px = missionScr[i * 2]!,
          py = missionScr[i * 2 + 1]!;
        if (
          missionHasCoord[i] &&
          px >= Math.min(x, endX) &&
          px <= Math.max(x, endX) &&
          py >= Math.min(y, endY) &&
          py <= Math.max(y, endY)
        )
          ids.push(i + 1);
      }
      return ids;
    },
    readStats(out: MapStats) {
      out.fps = stats.fps;
      out.zoom = stats.zoom;
      out.tileZ = stats.tileZ;
      out.follow = stats.follow;
      out.waypoints = stats.waypoints;
      out.trackPoints = stats.trackPoints;
      out.drawnTiles = stats.drawnTiles;
      out.visibleWaypoints = stats.visibleWaypoints;
      out.tiles.ready = stats.tiles.ready;
      out.tiles.pending = stats.tiles.pending;
      out.tiles.failed = stats.tiles.failed;
      out.tiles.cached = stats.tiles.cached;
      out.tiles.requests = stats.tiles.requests;
    },
    setTrackVisible(v: boolean) {
      trackVisible = v;
    },
    setLogTrack(lat: Float64Array, lon: Float64Array, count: number, fit: boolean | 'auto' = true) {
      const n = Math.min(count, lat.length, lon.length);
      // 拷贝：调用方（logState）下一份日志会换数组，持引用会画到别人的数据上
      logTrack.lat = lat.slice(0, n);
      logTrack.lon = lon.slice(0, n);
      logTrack.count = n;
      logTrackWorldX = new Float64Array(n);
      logTrackWorldY = new Float64Array(n);
      logTrackDirty = true;
      // fit=false：只把航迹画上去，不动用户当前视野（"实时 + 日志"同时看的场景）
      if (n === 0 || fit === false) return;
      fitPoints(logTrack.lat, logTrack.lon, n, fit);
    },
    fitMission() {
      fitPoints(missionLat, missionLon, missionCount, true, missionHasCoord);
    },
    setLogTrackVisible(v: boolean) {
      logTrackVisible = v;
    },
    setLogCursor(lat: number | null, lon: number | null) {
      logCursor.lat = lat === null ? Number.NaN : lat;
      logCursor.lon = lon === null ? Number.NaN : lon;
    },
    setMission(
      lat: Float64Array,
      lon: Float64Array,
      alt: Float32Array,
      count: number,
      homeLat: number,
      homeLon: number,
      hasHome: boolean,
      hasCoord?: Uint8Array
    ) {
      const n = Math.min(count, MAX_MISSION);
      missionLat.set(lat.subarray(0, n));
      missionLon.set(lon.subarray(0, n));
      missionAlt.set(alt.subarray(0, n));
      // 掩码缺省 = 全部用坐标（老调用方行为不变）
      if (hasCoord === undefined) {
        missionHasCoord.fill(1, 0, n);
      } else {
        missionHasCoord.set(hasCoord.subarray(0, n));
      }
      missionCount = n;
      missionHomeLat = homeLat;
      missionHomeLon = homeLon;
      hasMissionHome = hasHome;
      if (selectedSeq > n) selectedSeq = 0;
    },
    setSelected(seq: number) {
      selectedSeq = seq;
    },
    setEditEnabled(v: boolean) {
      editEnabled = v;
      if (!v) dragSeq = 0;
    },
    get debug() {
      return { editEnabled, missionCount, hasHome: hasMissionHome };
    }
  };
  // 调试出口：canvas 内部状态（编辑态、航点数）在 DOM 里看不到，
  // CDP 探针需要读它才能验证"双击是否真的进了地图"。只读，不改行为。
  (globalThis as unknown as Record<string, unknown>).__rgcsMap = handle;
  return handle;
}

/** 比例尺取整到 1/2/5 × 10^n */
function niceScale(m: number): number {
  if (m <= 0) return 1;
  const exp = Math.floor(Math.log10(m));
  const base = 10 ** exp;
  const f = m / base;
  const nice = f < 1.5 ? 1 : f < 3.5 ? 2 : f < 7.5 ? 5 : 10;
  return nice * base;
}
