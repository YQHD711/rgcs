/**
 * 姿态示意图的几何：**把一个长方体按 roll/pitch 转过去再等距投影**。
 *
 * ## 为什么不再用「把俯视图转 90°」
 *
 * 上一版是拿一张俯视的四轴轮廓，按面做 2D 旋转/镜像。用户看了直接说
 * 「图标提示容易让人误解」—— 因为俯视轮廓**根本没有第三个维度**：
 *
 *   · 「水平」与「机尾朝下」都是机头朝上的俯视轮廓，二维画不出差别；
 *   · 「左侧朝下」转 90° 之后看起来只是「机头朝右」，读不出"哪一侧贴地"；
 *   · 「倒扣」和「水平」除了镜像之外没有区别，而对称的四轴镜像看不出来。
 *
 * 校准要回答的其实只有一个问题：**这台机器现在哪个面朝地**。
 * 那是个三维问题，所以画三维：一个有机头（金色前脸）、有尾撑、有垂尾的长方体，
 * 按飞控要的姿态转好，再从斜上方看。哪个面贴地一眼就能看出来，而且六个面互不相同 ——
 * 因为**上下两个面颜色不同**（机顶亮、机腹暗）且各有自己的记号。
 *
 * ## 坐标与角度
 *
 * 机体 FRD（MAVLink 约定）：+x 机头、+y 右翼、**+z 机腹**（z 朝下）。
 * roll/pitch 与 `calibProtocol.SIDE_TARGET` 同一口径：roll 正 = 右侧下沉，
 * pitch 正 = 机头抬起。旋转式与面板里那个实时立方体（AccelCalibPanel.drawCube）
 * 完全一致 —— 同一个姿态在图标和立方体上必须长得一样，否则用户会以为自己看错了。
 *
 * 这些是**示意**不是真实透视：等比缩放、平行投影，只为方向感。
 */

export type Vec3 = [number, number, number];

/** 等距投影的屏幕右向 / 上向 / 相机方向（单位向量，均与视线正交） */
const RIGHT: Vec3 = [0.7071, -0.7071, 0];
const UP: Vec3 = [-0.4082, -0.4082, -0.8165];
const CAM: Vec3 = [0.5774, 0.5774, -0.5774];

function dot(a: Vec3, b: Vec3): number {
  return a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
}

/** 绕机体 x（横滚）再绕 y（俯仰）转到世界系。与 drawCube 的式子逐字一致 */
function rotator(rollDeg: number, pitchDeg: number): (v: Vec3) => Vec3 {
  const r = (rollDeg * Math.PI) / 180;
  const p = (pitchDeg * Math.PI) / 180;
  const cr = Math.cos(r);
  const sr = Math.sin(r);
  const cp = Math.cos(p);
  const sp = Math.sin(p);
  return (v: Vec3): Vec3 => {
    const [x, y, z] = v;
    const y1 = y * cr - z * sr;
    const z1 = y * sr + z * cr;
    return [x * cp + z1 * sp, y1, -x * sp + z1 * cp];
  };
}

/**
 * 机体外形尺寸（单位是"机体自身的比例尺"）。
 *
 * 比例刻意**扁而宽**：真机就是这样，而且细长的方盒在 54px 上会糊成一根棍子，
 * 分不出哪个面朝下。尾撑只留一小段 —— 它的作用是"标出机尾在哪头"，
 * 太长会把整张图压小一圈。
 */
const BODY = { x0: -0.58, x1: 0.86, hy: 0.5, hz: 0.32 };
const BOOM_X = -1.12;
const FIN = { x0: -0.82, x1: BOOM_X, top: -0.86 };

/**
 * 六个面 + 三个附件。`n` 是**机体坐标系**下的外法线，用来做背面剔除；
 * 颜色按「哪一面」定，不是按光照 —— 用户要认的是"这是机顶还是机腹"，不是明暗。
 */
const FACES: { key: string; n: Vec3; pts: Vec3[]; fill: string }[] = [
  {
    key: 'nose',
    n: [1, 0, 0],
    // 机头面：金色。**整面金**而不是画个小三角 —— 54px 上三角会糊成一团，
    // 而"金色那一头是机头"是零成本可读的。
    fill: '#c59a2b',
    pts: [
      [BODY.x1, -BODY.hy, -BODY.hz],
      [BODY.x1, BODY.hy, -BODY.hz],
      [BODY.x1, BODY.hy, BODY.hz],
      [BODY.x1, -BODY.hy, BODY.hz]
    ]
  },
  {
    key: 'tail',
    n: [-1, 0, 0],
    fill: '#3d4f5e',
    pts: [
      [BODY.x0, -BODY.hy, -BODY.hz],
      [BODY.x0, -BODY.hy, BODY.hz],
      [BODY.x0, BODY.hy, BODY.hz],
      [BODY.x0, BODY.hy, -BODY.hz]
    ]
  },
  {
    key: 'right',
    n: [0, 1, 0],
    fill: '#2d6ba8',
    pts: [
      [BODY.x0, BODY.hy, -BODY.hz],
      [BODY.x0, BODY.hy, BODY.hz],
      [BODY.x1, BODY.hy, BODY.hz],
      [BODY.x1, BODY.hy, -BODY.hz]
    ]
  },
  {
    key: 'left',
    n: [0, -1, 0],
    fill: '#6ab7ff',
    pts: [
      [BODY.x0, -BODY.hy, -BODY.hz],
      [BODY.x1, -BODY.hy, -BODY.hz],
      [BODY.x1, -BODY.hy, BODY.hz],
      [BODY.x0, -BODY.hy, BODY.hz]
    ]
  },
  {
    key: 'top',
    n: [0, 0, -1],
    // 机顶：亮绿（与面板里的实时立方体同一套配色）
    fill: '#35d07f',
    pts: [
      [BODY.x0, -BODY.hy, -BODY.hz],
      [BODY.x1, -BODY.hy, -BODY.hz],
      [BODY.x1, BODY.hy, -BODY.hz],
      [BODY.x0, BODY.hy, -BODY.hz]
    ]
  },
  {
    key: 'belly',
    n: [0, 0, 1],
    // 机腹：深石板灰。**和机顶必须强对比** —— 倒扣（机顶朝地）与水平（机腹朝地）
    // 在轮廓上是同一个形状，只有"看见的是哪一面"能区分这两格。
    // 用暗绿会和机顶的亮绿太像（缩到 54px 就是同一个绿），所以换中性深灰。
    fill: '#33475a',
    pts: [
      [BODY.x0, -BODY.hy, BODY.hz],
      [BODY.x0, BODY.hy, BODY.hz],
      [BODY.x1, BODY.hy, BODY.hz],
      [BODY.x1, -BODY.hy, BODY.hz]
    ]
  }
];

export interface PosePrimitive {
  /** 该图元的深度（越大越近），用于从远到近排序 */
  depth: number;
  kind: 'poly' | 'line' | 'dot';
  /** poly：多边形顶点（viewBox 坐标，逗号分隔） */
  points?: string;
  /** line：两端点 */
  x1?: number;
  y1?: number;
  x2?: number;
  y2?: number;
  /** dot：圆心与半径 */
  cx?: number;
  cy?: number;
  r?: number;
  fill?: string;
  stroke?: string;
  width?: number;
  dash?: string;
}

export interface PoseIconGeometry {
  /** 已按画家算法排好序，照着画即可 */
  items: PosePrimitive[];
  /** 地面线的 y（viewBox 坐标） */
  groundY: number;
}

/**
 * 六个标准姿态（与 `SIDE_TARGET` 同口径）。只用来标定**统一比例尺**。
 *
 * 为什么不能每个姿态各自缩放：六个格子并排摆着，用户是靠"同一个参照系里的角度"
 * 判断的。各自填满格子的话，"倒扣"那个斜着的方框会和"水平"一样大，
 * 看起来像换了一台机器；而且地面线会一格一个高度，反而更难比。
 */
const CANON: [number, number][] = [
  [0, 0],
  [-90, 0],
  [90, 0],
  [0, -90],
  [0, 90],
  [180, 0]
];

/** 地面线固定在 viewBox 的这个 y 上，六个格子共用 */
const GROUND_Y = 45;

/** 长春比：拿六个标准姿态的并集算一次，之后所有姿态共用 */
let FIT: { s: number; ox: number } | null = null;

const BODY_VERTICES: Vec3[] = [
  [BODY.x0, -BODY.hy, -BODY.hz],
  [BODY.x0, -BODY.hy, BODY.hz],
  [BODY.x0, BODY.hy, BODY.hz],
  [BODY.x0, BODY.hy, -BODY.hz],
  [BODY.x1, -BODY.hy, -BODY.hz],
  [BODY.x1, -BODY.hy, BODY.hz],
  [BODY.x1, BODY.hy, BODY.hz],
  [BODY.x1, BODY.hy, -BODY.hz],
  [BOOM_X, 0, 0],
  [FIN.x1, 0, FIN.top]
];

function fitOnce(): { s: number; ox: number } {
  if (FIT !== null) return FIT;
  let minX = Infinity;
  let maxX = -Infinity;
  let minY = Infinity;
  let maxY = -Infinity;
  for (const [roll, pitch] of CANON) {
    const rot = rotator(roll, pitch);
    for (const v of BODY_VERTICES) {
      const r = rot(v);
      const x = dot(r, RIGHT);
      const y = -dot(r, UP);
      if (x < minX) minX = x;
      if (x > maxX) maxX = x;
      if (y < minY) minY = y;
      if (y > maxY) maxY = y;
    }
  }
  // 94（留 3px 边）分给并集里较大的一边，六个姿态共用这个比例尺
  const s = 92 / Math.max(maxX - minX, maxY - minY, 1e-6);
  FIT = { s, ox: -(minX + maxX) / 2 };
  return FIT;
}

/**
 * 生成一个姿态的图元序列。
 *
 * @param rollDeg  横滚（度，正 = 右侧下沉）
 * @param pitchDeg 俯仰（度，正 = 机头抬起）
 * @param accent   机头面的颜色（当前该摆的那一面用高亮色）
 */
export function poseGeometry(rollDeg: number, pitchDeg: number, accent = '#c59a2b'): PoseIconGeometry {
  const rot = rotator(rollDeg, pitchDeg);
  const body = FACES.map((f) => ({
    ...f,
    fill: f.key === 'nose' ? accent : f.fill,
    rp: f.pts.map(rot),
    rn: rot(f.n)
  }));

  // ---- 统一比例尺 + 逐个姿态贴地 --------------------------------------------
  // 比例尺来自六个姿态的并集（大小一致）；上下位置则**每个姿态各自对齐地面线** ——
  // 否则「机头朝下」会把鼻子悬在半空，图就不像"摆在桌面上"。
  const { s, ox } = fitOnce();
  let minY = Infinity;
  let maxY = -Infinity;
  const raw: Vec3[] = [];
  for (const f of body) raw.push(...f.rp);
  raw.push(rot([BOOM_X, 0, 0]), rot([FIN.x1, 0, FIN.top]));
  for (const v of raw) {
    const y = -dot(v, UP);
    if (y < minY) minY = y;
    if (y > maxY) maxY = y;
  }
  const oy = GROUND_Y / s - maxY;
  const proj = (v: Vec3): [number, number] => [(dot(v, RIGHT) + ox) * s, (-dot(v, UP) + oy) * s];

  const items: PosePrimitive[] = [];

  // ---- 六个面：背面剔除 + 画家算法 -------------------------------------------
  for (const f of body) {
    if (dot(f.rn, CAM) <= 0) continue;
    let depth = 0;
    for (const v of f.rp) depth += dot(v, CAM);
    const pts = f.rp.map(proj);
    items.push({
      depth: depth / f.rp.length,
      kind: 'poly',
      points: pts.map(([x, y]) => x.toFixed(2) + ',' + y.toFixed(2)).join(' '),
      fill: f.fill,
      stroke: '#0b131a',
      width: 1.2
    });

    // 机顶 / 机腹各打一个记号。**看见哪一面**就是这两格的唯一区别，
    // 而"面"本身在 54px 上只是颜色差，加个记号才不至于看错。
    const center = f.pts.reduce<Vec3>((a, p) => [a[0] + p[0] / 4, a[1] + p[1] / 4, a[2] + p[2] / 4], [0, 0, 0]);
    const [cx, cy] = proj(rot(center));
    if (f.key === 'top') {
      // 机顶虚线圆环（"这一面朝上"）
      items.push({
        depth: depth / f.rp.length + 0.01,
        kind: 'dot',
        cx,
        cy,
        r: 3.4,
        fill: 'none',
        stroke: '#0b131a',
        width: 1.4
      });
    } else if (f.key === 'belly') {
      // 机腹实心点（"看到的是肚子"）
      items.push({ depth: depth / f.rp.length + 0.01, kind: 'dot', cx, cy, r: 2.6, fill: '#0b131a' });
    }
  }

  // ---- 尾撑：不对称的关键。没有它，「机头朝下」与「机尾朝下」都只是"斜着的方块"
  const tailPt: Vec3 = rot([BOOM_X, 0, 0]);
  const boomA = proj(rot([BODY.x0, 0, 0]));
  const boomB = proj(tailPt);
  const boomDepth = (dot(rot([BODY.x0, 0, 0]), CAM) + dot(tailPt, CAM)) / 2;
  items.push({
    depth: boomDepth,
    kind: 'line',
    x1: boomA[0],
    y1: boomA[1],
    x2: boomB[0],
    y2: boomB[1],
    stroke: '#5d7486',
    width: 4
  });

  // ---- 垂尾：朝机顶方向竖起的三角片。它让"机顶在哪边"在任意姿态下都看得出来
  const finPts = [rot([FIN.x0, 0, 0]), tailPt, rot([FIN.x1, 0, FIN.top])].map(proj);
  items.push({
    depth: dot(rot([FIN.x0, 0, FIN.top / 2]), CAM) - 0.01,
    kind: 'poly',
    points: finPts.map(([x, y]) => x.toFixed(2) + ',' + y.toFixed(2)).join(' '),
    fill: '#6aa0d8',
    stroke: '#0b131a',
    width: 1
  });

  items.sort((a, b) => a.depth - b.depth);
  return { items, groundY: GROUND_Y };
}
