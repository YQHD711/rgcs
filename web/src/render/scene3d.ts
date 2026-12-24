/**
 * 3D 场景渲染（Canvas2D + 手写透视投影）。
 *
 * 为什么不用 WebGL2：几何量只有几百条线段/三角形，Canvas2D 足够跑 60 fps；
 * 而 WebGL2 要引入着色器、深度缓冲、上下文丢失恢复（PITFALLS F3 还提到 iPad 上部分扩展受限）。
 * 遮挡关系用"按深度排序、远端先画"解决。
 *
 * 世界坐标 = ENU（东-北-上，单位米），原点取**第一帧位置**（home）。
 *
 * lat/lon → ENU 的近似（把假设写死在这里，别让后来人以为是精确投影）：
 *   north = (lat - homeLat) * 111320
 *   east  = (lon - homeLon) * 111320 * cos(homeLat)
 *   即**等距圆柱近似**：±10 km 内误差 < 1 m，再大就会明显拉伸。
 *   真要覆盖大范围得换正式的局部切平面，阶段 3 再说。
 *
 * 姿态：机体点在"前-右-下"（MAVLink/NED 习惯），按 **Z-Y-X（yaw→pitch→roll 的右乘序）**
 * 转到 NED，再把 NED 转 ENU：(E,N,U) = (ned.y, ned.x, -ned.z)。
 * 顺序反了（比如 roll 与 yaw 对调）飞机会看起来"歪着飞"，这是本文件最容易写错的地方。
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
import { get, commit, markClean, hasSeen } from '../state/telemetry';

const F_ROLL = 1;
const F_PITCH = 2;
const F_YAW = 3;
const F_LAT = 7;
const F_LON = 8;
const F_ALT_REL = 10;

/** 轨迹环形缓冲容量（点） */
export const TRACK_CAP = 500;
const MAX_WAYPOINTS = 128;
/** 图元上限（线段/三角形/文字共用） */
const MAX_PRIMS = 4096;

const DEG = Math.PI / 180;
const M_PER_DEG_LAT = 111320;
const FOV = 55 * DEG;

const COLOR_BG = '#080d13';
const COLOR_GRID = 0x16232e;
const COLOR_GRID_MAJOR = 0x22323f;
const COLOR_AXIS_N = 0x4aa3ff;
const COLOR_AXIS_E = 0x35d07f;
const COLOR_TRACK = 0x35d07f;
const COLOR_WP = 0xffb020;
const COLOR_WP_LINK = 0x4a3a12;

export type CameraMode = 'follow' | 'top' | 'free';

export interface Scene3DStats {
  fps: number;
  drawMs: number;
  prims: number;
  trackPoints: number;
  waypoints: number;
  mode: CameraMode;
  distance: number;
  yawDeg: number;
  pitchDeg: number;
  /** 飞机相对 home 的位移（米），用于确认 ENU 换算正确 */
  offsetM: number;
  altM: number;
}

export interface Scene3DHandle {
  start(): void;
  stop(): void;
  resize(): void;
  /** 航点：Float32Array，[lat, lon, alt] 交错，alt 是相对高度（米） */
  setWaypoints(latLonAlt: Float32Array, count: number): void;
  setMode(mode: CameraMode): void;
  reset(): void;
  readStats(out: Scene3DStats): void;
  readonly fps: number;
  readonly drawMs: number;
  readonly mode: CameraMode;
}

interface Vec3 {
  x: number;
  y: number;
  z: number;
}

export function createScene3D(canvas: HTMLCanvasElement, opts: { mode?: CameraMode } = {}): Scene3DHandle {
  const got = canvas.getContext('2d', { alpha: false });
  if (got === null) {
    return {
      start() {},
      stop() {},
      resize() {},
      setWaypoints() {},
      setMode() {},
      reset() {},
      readStats() {},
      get fps() {
        return 0;
      },
      get drawMs() {
        return 0;
      },
      get mode() {
        return opts.mode ?? 'follow';
      }
    };
  }
  const ctx: CanvasRenderingContext2D = got;

  let cssW = 1;
  let cssH = 1;
  let dpr = 1;

  let mode: CameraMode = opts.mode ?? 'follow';
  /** 相机方位角（弧度）：0 = 相机在目标正北、朝南看。跟随模式下会自动取机头反方向 */
  let camYaw = Math.PI;
  /** 俯仰（弧度）：负值 = 相机在上方俯视 */
  let camPitch = -28 * DEG;
  let camDist = 90;

  // ---- 飞机（ENU）----
  let haveAircraft = false;
  const aircraft: Vec3 = { x: 0, y: 0, z: 0 };
  let roll = 0;
  let pitch = 0;
  let yaw = 0;
  let homeLat = Number.NaN;
  let homeLon = Number.NaN;

  // ---- 轨迹（ENU 环形缓冲）----
  const trackX = new Float32Array(TRACK_CAP);
  const trackY = new Float32Array(TRACK_CAP);
  const trackZ = new Float32Array(TRACK_CAP);
  let trackHead = 0;
  let trackCount = 0;
  let lastTrackX = Number.NaN;
  let lastTrackY = Number.NaN;

  // ---- 航点 ----
  /** 原始经纬度（home 未定之前先存这里） */
  const wpRaw = new Float32Array(MAX_WAYPOINTS * 3);
  let wpRawCount = 0;
  /** 转换到 ENU 后的结果 */
  const wpX = new Float32Array(MAX_WAYPOINTS);
  const wpY = new Float32Array(MAX_WAYPOINTS);
  const wpZ = new Float32Array(MAX_WAYPOINTS);
  let wpCount = 0;
  let wpConverted = false;

  // ---- 图元暂存（预分配）----
  const primDepth = new Float32Array(MAX_PRIMS);
  const primKind = new Uint8Array(MAX_PRIMS); // 0=line 1=tri 2=text
  const primPts = new Float32Array(MAX_PRIMS * 6);
  const primColor = new Uint32Array(MAX_PRIMS);
  const primOrder = new Int32Array(MAX_PRIMS);
  const primTextIdx = new Int32Array(MAX_PRIMS);
  const textPool: string[] = [];
  let primCount = 0;
  /** 排序比较器要读当前帧的深度数组；用实例变量而不是参数，避免每帧创建闭包 */
  let sortDepth = primDepth;

  function cmpDepth(a: number, b: number): number {
    // 远的先画（depth 越大越远）
    return sortDepth[b]! - sortDepth[a]!;
  }

  const cam = { fx: 0, fy: 0, fz: 0, rx: 0, ry: 0, rz: 0, ux: 0, uy: 0, uz: 0, px: 0, py: 0, pz: 0 };
  const proj = { sx: 0, sy: 0, z: 0 };
  const tmp: Vec3 = { x: 0, y: 0, z: 0 };

  let fps = 0;
  let fpsFrames = 0;
  let fpsStart = 0;
  let lastTs = 0;
  let drawMs = 0;

  const stats: Scene3DStats = {
    fps: 0,
    drawMs: 0,
    prims: 0,
    trackPoints: 0,
    waypoints: 0,
    mode,
    distance: camDist,
    yawDeg: 0,
    pitchDeg: 0,
    offsetM: 0,
    altM: 0
  };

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
  }

  // -------------------------------------------------------------------------
  // 数学
  // -------------------------------------------------------------------------

  function toEnu(lat: number, lon: number, alt: number, out: Vec3): void {
    out.y = (lat - homeLat) * M_PER_DEG_LAT;
    out.x = (lon - homeLon) * M_PER_DEG_LAT * Math.cos(homeLat * DEG);
    out.z = alt;
  }

  /**
   * 机体点（前-右-下）→ ENU。
   * 右乘序：先 Rx(roll) 再 Ry(pitch) 再 Rz(yaw)，得到 NED；最后 (E,N,U)=(y,x,-z)。
   * roll 绕的是**机头轴**（机体 X），不是世界 X —— 这就是为什么必须先转再 yaw。
   */
  function bodyToEnu(bx: number, by: number, bz: number, out: Vec3): void {
    const cr = Math.cos(roll);
    const sr = Math.sin(roll);
    const y1 = by * cr - bz * sr;
    const z1 = by * sr + bz * cr;

    const cp = Math.cos(pitch);
    const sp = Math.sin(pitch);
    const x2 = bx * cp + z1 * sp;
    const z2 = -bx * sp + z1 * cp;

    const cy = Math.cos(yaw);
    const sy = Math.sin(yaw);
    const xn = x2 * cy - y1 * sy;
    const yn = x2 * sy + y1 * cy;

    out.x = yn;
    out.y = xn;
    out.z = -z2;
  }

  /**
   * 轨道相机：相机固定在目标点的球坐标上。
   *   offset = dist * (cos(pitch)·sin(yaw), cos(pitch)·cos(yaw), -sin(pitch))
   * yaw=0 → 相机在目标正北；pitch<0 → 相机在上方。这样俯仰/方位角都直观。
   */
  function setupCamera(tx: number, ty: number, tz: number): void {
    const cp = Math.cos(camPitch);
    cam.px = tx + camDist * cp * Math.sin(camYaw);
    cam.py = ty + camDist * cp * Math.cos(camYaw);
    cam.pz = tz - camDist * Math.sin(camPitch);

    let fx = tx - cam.px;
    let fy = ty - cam.py;
    let fz = tz - cam.pz;
    const fl = Math.hypot(fx, fy, fz) || 1;
    fx /= fl;
    fy /= fl;
    fz /= fl;

    // 右向 = 前 × 世界上(0,0,1)，化简后就是 (fy, -fx, 0)
    let rx = fy;
    let ry = -fx;
    const rl = Math.hypot(rx, ry) || 1;
    rx /= rl;
    ry /= rl;

    // 上向 = 右 × 前
    const ux = ry * fz - 0 * fy;
    const uy = 0 * fx - rx * fz;
    const uz = rx * fy - ry * fx;

    cam.fx = fx;
    cam.fy = fy;
    cam.fz = fz;
    cam.rx = rx;
    cam.ry = ry;
    cam.rz = 0;
    cam.ux = ux;
    cam.uy = uy;
    cam.uz = uz;
  }

  function focal(): number {
    return cssH / 2 / Math.tan(FOV / 2);
  }

  /** 世界点 → 屏幕；返回 false 表示在相机背后（或太近） */
  function project(wx: number, wy: number, wz: number): boolean {
    const dx = wx - cam.px;
    const dy = wy - cam.py;
    const dz = wz - cam.pz;
    const zc = dx * cam.fx + dy * cam.fy + dz * cam.fz;
    if (zc <= 0.1) return false;
    const xc = dx * cam.rx + dy * cam.ry + dz * cam.rz;
    const yc = dx * cam.ux + dy * cam.uy + dz * cam.uz;
    const f = focal();
    proj.sx = cssW / 2 + (f * xc) / zc;
    proj.sy = cssH / 2 - (f * yc) / zc;
    proj.z = zc;
    return true;
  }

  // -------------------------------------------------------------------------
  // 图元
  // -------------------------------------------------------------------------

  function pushLine(x1: number, y1: number, z1: number, x2: number, y2: number, z2: number, color: number): void {
    if (primCount >= MAX_PRIMS) return;
    if (!project(x1, y1, z1)) return;
    const ax = proj.sx;
    const ay = proj.sy;
    const za = proj.z;
    if (!project(x2, y2, z2)) return;
    const i = primCount++;
    primKind[i] = 0;
    primDepth[i] = (za + proj.z) / 2;
    primColor[i] = color;
    const o = i * 6;
    primPts[o] = ax;
    primPts[o + 1] = ay;
    primPts[o + 2] = proj.sx;
    primPts[o + 3] = proj.sy;
  }

  function pushTri(
    ax: number,
    ay: number,
    az: number,
    bx: number,
    by: number,
    bz: number,
    cx: number,
    cy: number,
    cz: number,
    color: number
  ): void {
    if (primCount >= MAX_PRIMS) return;
    if (!project(ax, ay, az)) return;
    const p0x = proj.sx;
    const p0y = proj.sy;
    const z0 = proj.z;
    if (!project(bx, by, bz)) return;
    const p1x = proj.sx;
    const p1y = proj.sy;
    const z1 = proj.z;
    if (!project(cx, cy, cz)) return;
    const i = primCount++;
    primKind[i] = 1;
    primDepth[i] = (z0 + z1 + proj.z) / 3;
    primColor[i] = color;
    const o = i * 6;
    primPts[o] = p0x;
    primPts[o + 1] = p0y;
    primPts[o + 2] = p1x;
    primPts[o + 3] = p1y;
    primPts[o + 4] = proj.sx;
    primPts[o + 5] = proj.sy;
  }

  function pushText(wx: number, wy: number, wz: number, text: string, color: number): void {
    if (primCount >= MAX_PRIMS) return;
    if (!project(wx, wy, wz)) return;
    const i = primCount++;
    primKind[i] = 2;
    primDepth[i] = proj.z;
    primColor[i] = color;
    primTextIdx[i] = textPool.length;
    textPool.push(text);
    const o = i * 6;
    primPts[o] = proj.sx;
    primPts[o + 1] = proj.sy;
  }

  // -------------------------------------------------------------------------
  // 场景
  // -------------------------------------------------------------------------

  function buildGrid(cx: number, cy: number): void {
    // 网格间距跟着相机距离走：太密看不清，太疏没参照物
    const step = camDist > 400 ? 100 : camDist > 150 ? 50 : camDist > 60 ? 20 : 10;
    const half = step * 6;
    const baseX = Math.round(cx / step) * step;
    const baseY = Math.round(cy / step) * step;
    for (let i = -6; i <= 6; i++) {
      const color = i === 0 ? COLOR_GRID_MAJOR : COLOR_GRID;
      const gx = baseX + i * step;
      const gy = baseY + i * step;
      pushLine(gx, baseY - half, 0, gx, baseY + half, 0, color);
      pushLine(baseX - half, gy, 0, baseX + half, gy, 0, color);
    }
    pushText(baseX, baseY + half, 0, 'N', COLOR_AXIS_N);
    pushText(baseX + half, baseY, 0, 'E', COLOR_AXIS_E);
  }

  function buildAircraft(): void {
    // 机体轮廓（米）：机头 +X（前）、+Y（右）、+Z（下）
    const L = 1.4;
    const W = 1.8;
    const body = [L, 0, 0, 0.25, -W / 2, 0, 0.25, W / 2, 0, -L * 0.7, 0, 0, -L * 0.7, 0, -0.5, 0, 0, 0.35];
    // 6 个机体点 → ENU
    const wx0 = aircraft.x;
    const wy0 = aircraft.y;
    const wz0 = aircraft.z;
    const out: Vec3[] = [
      tmp,
      { x: 0, y: 0, z: 0 },
      { x: 0, y: 0, z: 0 },
      { x: 0, y: 0, z: 0 },
      { x: 0, y: 0, z: 0 },
      { x: 0, y: 0, z: 0 }
    ];
    for (let i = 0; i < 6; i++) {
      bodyToEnu(body[i * 3]!, body[i * 3 + 1]!, body[i * 3 + 2]!, tmp);
      const p = out[i]!;
      p.x = wx0 + tmp.x;
      p.y = wy0 + tmp.y;
      p.z = wz0 + tmp.z;
    }
    const nose = out[0]!;
    const lw = out[1]!;
    const rw = out[2]!;
    const tail = out[3]!;
    const fin = out[4]!;
    const belly = out[5]!;

    // 两个机翼三角（按深度排序由外层统一处理）
    pushTri(nose.x, nose.y, nose.z, lw.x, lw.y, lw.z, tail.x, tail.y, tail.z, 0x1d3a52);
    pushTri(nose.x, nose.y, nose.z, tail.x, tail.y, tail.z, rw.x, rw.y, rw.z, 0x1d3a52);
    // 尾翼与机身
    pushLine(tail.x, tail.y, tail.z, fin.x, fin.y, fin.z, 0x8ea4b5);
    pushLine(lw.x, lw.y, lw.z, rw.x, rw.y, rw.z, 0x8ea4b5);
    pushLine(nose.x, nose.y, nose.z, belly.x, belly.y, belly.z, 0xc9d7e2);
    // 机头方向高亮
    pushLine(nose.x, nose.y, nose.z, lw.x, lw.y, lw.z, 0x35d07f);
    pushLine(nose.x, nose.y, nose.z, rw.x, rw.y, rw.z, 0x35d07f);
    // 垂直投影线：没有它就看不出飞机有多高
    pushLine(aircraft.x, aircraft.y, aircraft.z, aircraft.x, aircraft.y, 0, 0x2f4553);
  }

  function buildScene(): void {
    primCount = 0;
    textPool.length = 0;

    const following = mode === 'follow' && haveAircraft;
    if (following) {
      // 跟随：相机挂在机尾后方（飞机朝北 yaw=0 时，相机在南侧 → 方位角 π）
      camYaw = yaw + Math.PI;
      camPitch = -34 * DEG;
    }
    const tx = following ? aircraft.x : 0;
    const ty = following ? aircraft.y : 0;
    /**
     * 目标点取**飞机与地面的中点**而不是飞机本身。
     * 为什么：飞机在 120 m 高时，若相机盯着飞机（俯角仅 -30°），地面会完全掉出视野，
     * 画面里只剩一格三角机翼悬在虚空里 —— 那就失去了 3D 面板"判断高度"的意义。
     * 取中点后，飞机在上方、地面网格在下方，两者同框。
     */
    const tz = following ? aircraft.z * 0.75 : 0;

    setupCamera(tx, ty, tz);
    buildGrid(tx, ty);

    for (let i = 1; i < trackCount; i++) {
      const a = (trackHead - trackCount + i - 1 + TRACK_CAP) % TRACK_CAP;
      const b = (trackHead - trackCount + i + TRACK_CAP) % TRACK_CAP;
      pushLine(trackX[a]!, trackY[a]!, trackZ[a]!, trackX[b]!, trackY[b]!, trackZ[b]!, COLOR_TRACK);
    }

    for (let i = 0; i < wpCount; i++) {
      const x = wpX[i]!;
      const y = wpY[i]!;
      const z = wpZ[i]!;
      const s = 2.5;
      pushLine(x - s, y, z, x + s, y, z, COLOR_WP);
      pushLine(x, y - s, z, x, y + s, z, COLOR_WP);
      pushLine(x, y, z - s, x, y, z + s, COLOR_WP);
      pushText(x, y, z + 5, String(i + 1), COLOR_WP);
      if (i > 0) pushLine(wpX[i - 1]!, wpY[i - 1]!, wpZ[i - 1]!, x, y, z, COLOR_WP_LINK);
    }

    if (haveAircraft) buildAircraft();
  }

  /** home 确定后，把缓存的航点经纬度转成 ENU（只转一次） */
  function convertWaypoints(): void {
    if (wpConverted || wpRawCount === 0 || !Number.isFinite(homeLat)) return;
    const o: Vec3 = { x: 0, y: 0, z: 0 };
    for (let i = 0; i < wpRawCount; i++) {
      toEnu(wpRaw[i * 3]!, wpRaw[i * 3 + 1]!, wpRaw[i * 3 + 2]!, o);
      wpX[i] = o.x;
      wpY[i] = o.y;
      wpZ[i] = o.z;
    }
    wpCount = wpRawCount;
    wpConverted = true;
  }

  // -------------------------------------------------------------------------
  // 绘制
  // -------------------------------------------------------------------------

  function hex(c: number): string {
    return '#' + c.toString(16).padStart(6, '0');
  }

  function draw(): void {
    ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
    ctx.fillStyle = COLOR_BG;
    ctx.fillRect(0, 0, cssW, cssH);

    if (!haveAircraft) {
      ctx.fillStyle = '#5d7486';
      ctx.font = '12px ui-monospace, SFMono-Regular, Menlo, monospace';
      ctx.textAlign = 'center';
      ctx.textBaseline = 'middle';
      ctx.fillText(tr('full.full-studio.scene3d.waitingForPositionDataFields'), cssW / 2, cssH / 2);
      return;
    }

    buildScene();

    // 按深度排序：远的先画，近的覆盖上去
    for (let i = 0; i < primCount; i++) primOrder[i] = i;
    sortDepth = primDepth;
    const order = primOrder.subarray(0, primCount);
    order.sort(cmpDepth);

    ctx.lineWidth = 1;
    for (let k = 0; k < primCount; k++) {
      const i = order[k]!;
      const kind = primKind[i]!;
      const o = i * 6;
      if (kind === 2) {
        const text = textPool[primTextIdx[i]!];
        if (text === undefined) continue;
        ctx.fillStyle = hex(primColor[i]!);
        ctx.font = '10px ui-monospace, SFMono-Regular, Menlo, monospace';
        ctx.textAlign = 'center';
        ctx.textBaseline = 'middle';
        ctx.fillText(text, primPts[o]!, primPts[o + 1]!);
        continue;
      }
      ctx.strokeStyle = hex(primColor[i]!);
      ctx.beginPath();
      ctx.moveTo(primPts[o]!, primPts[o + 1]!);
      ctx.lineTo(primPts[o + 2]!, primPts[o + 3]!);
      if (kind === 1) {
        ctx.lineTo(primPts[o + 4]!, primPts[o + 5]!);
        ctx.closePath();
        ctx.fillStyle = hex(primColor[i]!);
        ctx.fill();
      } else {
        ctx.stroke();
      }
    }

    // ---- 叠加信息：坐标系/模式/距离 + 比例尺 ----
    ctx.font = '11px ui-monospace, SFMono-Regular, Menlo, monospace';
    ctx.textAlign = 'left';
    ctx.textBaseline = 'bottom';
    ctx.fillStyle = 'rgba(6,9,13,0.66)';
    ctx.fillRect(0, cssH - 22, Math.min(cssW, 360), 22);
    ctx.fillStyle = '#8ea4b5';
    const modeLabel =
      mode === 'follow'
        ? tr('full.full-studio.scene3d.follow')
        : mode === 'top'
          ? tr('full.full-studio.scene3d.top')
          : tr('full.full-studio.scene3d.free');
    ctx.fillText(
      tr('full.full-studio.scene3d.enuM') +
        modeLabel +
        ' · ' +
        Math.round(camDist) +
        tr('full.full-studio.scene3d.mAlt') +
        aircraft.z.toFixed(1) +
        'm',
      6,
      cssH - 6
    );

    const f = focal();
    const metersPerPx = camDist / f;
    const barM = Math.max(1, Math.round((metersPerPx * 90) / 5) * 5);
    const barPx = barM / metersPerPx;
    ctx.strokeStyle = '#c9d7e2';
    ctx.beginPath();
    ctx.moveTo(cssW - 16 - barPx, cssH - 11);
    ctx.lineTo(cssW - 16, cssH - 11);
    ctx.stroke();
    ctx.fillStyle = '#c9d7e2';
    ctx.textAlign = 'right';
    ctx.fillText(barM + ' m', cssW - 16, cssH - 14);
  }

  function frame(now: number): void {
    raf = requestAnimationFrame(frame);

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

    commit();
    const v = get();

    if (hasSeen(F_LAT) && hasSeen(F_LON)) {
      const lat = v[F_LAT]!;
      const lon = v[F_LON]!;
      if (!Number.isFinite(homeLat)) {
        homeLat = lat;
        homeLon = lon;
      }
      toEnu(lat, lon, hasSeen(F_ALT_REL) ? v[F_ALT_REL]! : 0, tmp);
      aircraft.x = tmp.x;
      aircraft.y = tmp.y;
      aircraft.z = tmp.z;
      haveAircraft = true;
      roll = hasSeen(F_ROLL) ? v[F_ROLL]! : 0;
      pitch = hasSeen(F_PITCH) ? v[F_PITCH]! : 0;
      yaw = hasSeen(F_YAW) ? v[F_YAW]! : 0;
      convertWaypoints();

      // 轨迹：移动超过 0.5 m 才记点
      if (
        Number.isNaN(lastTrackX) ||
        Math.abs(aircraft.x - lastTrackX) > 0.5 ||
        Math.abs(aircraft.y - lastTrackY) > 0.5
      ) {
        trackX[trackHead] = aircraft.x;
        trackY[trackHead] = aircraft.y;
        trackZ[trackHead] = aircraft.z;
        trackHead = (trackHead + 1) % TRACK_CAP;
        if (trackCount < TRACK_CAP) trackCount++;
        lastTrackX = aircraft.x;
        lastTrackY = aircraft.y;
      }
    }

    const t0 = performance.now();
    draw();
    const dt = performance.now() - t0;
    drawMs = drawMs === 0 ? dt : drawMs * 0.85 + dt * 0.15;

    stats.fps = fps;
    stats.drawMs = drawMs;
    stats.prims = primCount;
    stats.trackPoints = trackCount;
    stats.waypoints = wpCount;
    stats.mode = mode;
    stats.distance = camDist;
    stats.yawDeg = (((camYaw / DEG) % 360) + 360) % 360;
    stats.pitchDeg = camPitch / DEG;
    stats.offsetM = Math.hypot(aircraft.x, aircraft.y);
    stats.altM = aircraft.z;

    markClean();
  }

  // -------------------------------------------------------------------------
  // 交互
  // -------------------------------------------------------------------------

  let dragging = false;
  let dragX = 0;
  let dragY = 0;

  function onPointerDown(ev: PointerEvent): void {
    dragging = true;
    dragX = ev.clientX;
    dragY = ev.clientY;
    // 一动鼠标就切自由视角：跟随模式下相机角度每帧被机头覆盖，不切的话拖拽没效果
    mode = 'free';
    canvas.setPointerCapture(ev.pointerId);
  }

  function onPointerMove(ev: PointerEvent): void {
    if (!dragging) return;
    camYaw -= (ev.clientX - dragX) * 0.006;
    camPitch = Math.max(-88 * DEG, Math.min(20 * DEG, camPitch - (ev.clientY - dragY) * 0.006));
    dragX = ev.clientX;
    dragY = ev.clientY;
  }

  function onPointerUp(ev: PointerEvent): void {
    dragging = false;
    if (canvas.hasPointerCapture(ev.pointerId)) canvas.releasePointerCapture(ev.pointerId);
  }

  function onWheel(ev: WheelEvent): void {
    ev.preventDefault();
    camDist = Math.max(5, Math.min(5000, camDist * (ev.deltaY > 0 ? 1.15 : 0.87)));
  }

  function setMode(next: CameraMode): void {
    mode = next;
    if (next === 'top') {
      camPitch = -88 * DEG;
      camYaw = 0;
      camDist = Math.max(camDist, 80);
    } else if (next === 'follow') {
      camPitch = -34 * DEG;
      // 高度 120 m 的飞机，相机贴着 60 m 是看不到地面的；按高度给距离
      camDist = Math.max(60, aircraft.z);
    }
  }

  function reset(): void {
    setMode('follow');
  }

  function onDblClick(): void {
    reset();
  }

  let raf = 0;
  let running = false;
  let observer: ResizeObserver | null = null;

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
    raf = requestAnimationFrame(frame);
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
  }

  return {
    start,
    stop,
    resize,
    setWaypoints(latLonAlt: Float32Array, count: number) {
      const n = Math.min(count, MAX_WAYPOINTS);
      wpRaw.set(latLonAlt.subarray(0, n * 3));
      wpRawCount = n;
      wpConverted = false;
      // home 还没定就先不转（panel 可能在第一帧数据之前就设好航点）
      convertWaypoints();
    },
    setMode,
    reset,
    readStats(out: Scene3DStats) {
      out.fps = stats.fps;
      out.drawMs = stats.drawMs;
      out.prims = stats.prims;
      out.trackPoints = stats.trackPoints;
      out.waypoints = stats.waypoints;
      out.mode = stats.mode;
      out.distance = stats.distance;
      out.yawDeg = stats.yawDeg;
      out.pitchDeg = stats.pitchDeg;
      out.offsetM = stats.offsetM;
      out.altM = stats.altM;
    },
    get fps() {
      return fps;
    },
    get drawMs() {
      return drawMs;
    },
    get mode() {
      return mode;
    }
  };
}
