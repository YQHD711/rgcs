/**
 * 预设布局。**按场景挑面板，不是把所有面板塞满**。
 *
 * 20 套预设按真实任务拆分。默认是单面板分页，因此面板声明顺序就是页签顺序和默认首屏；切到总览时再统一排成网格。
 *
 * 预设优先展示当前任务最常用的面板，减少分页寻找；相互重复或跨任务的面板留给专用预设。
 * 预设数量与 id 是持久化契约，调整组合时保持稳定。
 *
 * 面板全集共 52 个，这份清单保证**每一个都在某个预设里有归属场景**——
 * 新加面板时请顺手给它找个家（找不到就说明它该并进已有面板，而不是再开一页）。
 *
 * 找面板的顺序是「我现在要干什么」，所以预设按 5 组排列（下拉里是 optgroup）：
 *
 *   飞行操作   —— 眼睛在窗外，扫一眼要知道姿态、位置、健康度、还能立刻切模式
 *   装机与校准 —— 装完机第一次上电到首飞前：机架、执行器、传感器、IMU 引导
 *   调校与诊断 —— 改参数、看振动、查链路、扒协议
 *   配置与安全 —— 起飞前逐项核对与长期配置
 *   规划与数据 —— 画航线、调云台、RTK、落地复盘
 */

import type { LayoutDoc, LayoutNode } from './types';
import { newId, normalizeSizes, toFitGrid, walkPanels } from './layout';
import type { PanelNode } from './types';
import { isPanelEnabled } from './edition';
import { t } from '../lib/i18n/lang.svelte.ts';

/** 复制预设时保留 name/summary 的 getter，别把显示文案冻结成当前语言。 */
function clonePreset(preset: Preset, build: () => LayoutDoc): Preset {
  const copy = Object.create(Object.getPrototypeOf(preset), Object.getOwnPropertyDescriptors(preset)) as Preset;
  Object.defineProperty(copy, 'build', { value: build, enumerable: true, writable: true, configurable: true });
  return copy;
}

function panel(type: string, config: Record<string, unknown> = {}): LayoutNode {
  return { kind: 'panel', id: newId(), type, config };
}

/** 带比例的 split。原来的均分版本在五套预设里一次都没用到，直接去掉了 */
function splitAt(direction: 'row' | 'column', sizes: number[], children: LayoutNode[]): LayoutNode {
  return { kind: 'split', id: newId(), direction, sizes, children };
}

/** 竖排两/三块的简写：写布局时 direction 全是 column，省得数括号 */
function col(sizes: number[], children: LayoutNode[]): LayoutNode {
  return splitAt('column', sizes, children);
}

/** 横排的简写 */
function row(sizes: number[], children: LayoutNode[]): LayoutNode {
  return splitAt('row', sizes, children);
}

/** 预设分组。数组顺序 = 下拉里的 optgroup 顺序 */
export type PresetGroup = '飞行操作' | '装机与校准' | '调校与诊断' | '配置与安全' | '规划与数据';

export const PRESET_GROUPS: readonly PresetGroup[] = [
  '飞行操作',
  '装机与校准',
  '调校与诊断',
  '配置与安全',
  '规划与数据'
];

export interface Preset {
  /** 稳定 id：写进 localStorage 的当前选择，改名可以，改 id 会让旧选择落空 */
  id: string;
  name: string;
  group: PresetGroup;
  /** 一句话说明这一页是给什么场面用的；下拉里的 title 与切换后的提示都用它 */
  summary: string;
  build(): LayoutDoc;
}

/** 曲线默认那三条：roll/pitch 走左轴，alt_rel 走右轴 */
function plotSeries(windowS: number) {
  return {
    series: [
      { id: 1, axis: 'left', color: '#35d07f', visible: true },
      { id: 2, axis: 'left', color: '#4aa3ff', visible: true },
      { id: 10, axis: 'right', color: '#ffb020', visible: true }
    ],
    window_s: windowS
  };
}

/** 完整的 20 套预设定义（不做任何发行版过滤；供 buildPresets / 测试使用） */
export const RAW_PRESETS: readonly Preset[] = [
  // ---------------------------------------------------------------- 飞行操作
  {
    id: 'flight',
    get name() {
      return t('full.full-studio.preset.flight.name');
    },
    group: '飞行操作',
    get summary() {
      return t('full.full-studio.preset.flight.summary');
    },
    build: () => ({
      version: 1,
      name: t('full.full-studio.preset.flight.name'),
      // 页签顺序优先保证地图与飞行动作；地图已内嵌姿态仪，不再重复放 HUD。
      root: row(
        [0.2, 0.2, 0.2, 0.2, 0.2],
        [
          panel('map', { provider: 'esri-hybrid' }),
          panel('actions'),
          panel('joystick'),
          panel('status'),
          panel('plot', plotSeries(30))
        ]
      )
    })
  },
  {
    id: 'attitude',
    get name() {
      return t('full.full-studio.preset.attitude.name');
    },
    group: '飞行操作',
    get summary() {
      return t('full.full-studio.preset.attitude.summary');
    },
    build: () => ({
      version: 1,
      name: t('full.full-studio.preset.attitude.name'),
      // 3D 场景要方一点才看得出滚转，所以给 0.44 并独占一列；
      // HUD 与曲线上下排，数值表在最右——它是"逐字段核对"的工具，只在怀疑时看一眼。
      root: row(
        [0.44, 0.32, 0.24],
        [
          panel('scene3d'),
          col([0.6, 0.4], [panel('hud'), panel('plot', plotSeries(30))]),
          col([0.55, 0.45], [panel('status'), panel('table')])
        ]
      )
    })
  },

  // ------------------------------------------------------------ 装机与校准
  {
    id: 'setup',
    get name() {
      return t('full.full-studio.preset.setup.name');
    },
    group: '装机与校准',
    get summary() {
      return t('full.full-studio.preset.setup.summary');
    },
    build: () => ({
      version: 1,
      name: t('full.full-studio.preset.setup.name'),
      // 默认先打开向导；随后按传感器校准、遥控输入、状态、飞控消息的装机顺序检查。
      root: row(
        [0.2, 0.2, 0.2, 0.2, 0.1, 0.1],
        [panel('wizard'), panel('calib'), panel('rc'), panel('status'), panel('messages'), panel('osd')]
      )
    })
  },
  {
    id: 'hardware',
    get name() {
      return t('full.full-studio.preset.hardware.name');
    },
    group: '装机与校准',
    get summary() {
      return t('full.full-studio.preset.hardware.summary');
    },
    build: () => ({
      version: 1,
      name: t('full.full-studio.preset.hardware.name'),
      // 三列各 2 块以内：机架（示意图要看形状）给窄一点，
      // 执行器最宽——它有通道列表 + 逐个转电机的按钮，挤了就会点错电机。
      root: row([0.26, 0.36, 0.38], [panel('airframe'), panel('rc'), panel('actuators')])
    })
  },
  {
    id: 'sensors',
    get name() {
      return t('full.full-studio.preset.sensors.name');
    },
    group: '装机与校准',
    get summary() {
      return t('full.full-studio.preset.sensors.summary');
    },
    build: () => ({
      version: 1,
      name: t('full.full-studio.preset.sensors.name'),
      root: row(
        [0.48, 0.26, 0.26],
        [panel('calib'), panel('status'), col([0.5, 0.5], [panel('def-ekf'), panel('def-stream-rates')])]
      )
    })
  },

  // ------------------------------------------------------------ 调校与诊断
  {
    id: 'tuning',
    get name() {
      return t('full.full-studio.preset.tuning.name');
    },
    group: '调校与诊断',
    get summary() {
      return t('full.full-studio.preset.tuning.summary');
    },
    build: () => ({
      version: 1,
      name: t('full.full-studio.preset.tuning.name'),
      // 调参时飞机在地上，地图/HUD 一律不放。
      // 左侧参数树给 0.44（要能同时看到参数名与说明），右侧两组滑块各占一列。
      root: row(
        [0.44, 0.3, 0.26],
        [
          // PID 是本预设的主任务，作为默认首屏；通用参数树放在第二页。
          panel('pid'),
          panel('params'),
          col([0.5, 0.5], [panel('def-ekf'), panel('def-stream-rates')])
        ]
      )
    })
  },
  {
    id: 'vibration',
    get name() {
      return t('full.full-studio.preset.vibration.name');
    },
    group: '调校与诊断',
    get summary() {
      return t('full.full-studio.preset.vibration.summary');
    },
    build: () => ({
      version: 1,
      name: t('full.full-studio.preset.vibration.name'),
      // 频谱图横轴是频率，越宽越好；曲线给 60 s 窗口配合看"什么时候振"。
      root: row(
        [0.44, 0.32, 0.24],
        [panel('spectrum'), panel('plot', plotSeries(60)), col([0.6, 0.4], [panel('status'), panel('messages')])]
      )
    })
  },
  {
    id: 'link',
    get name() {
      return t('full.full-studio.preset.link.name');
    },
    group: '调校与诊断',
    get summary() {
      return t('full.full-studio.preset.link.summary');
    },
    build: () => ({
      version: 1,
      name: t('full.full-studio.preset.link.name'),
      // 诊断链路只关心"发没发、收没收到、多少次"，
      // 所以五块里没有一块是图形——全部是列表/计数，宽度够就能读。
      // nsh 与串口直通放在「串口与直通」专用预设，避免链路观察页混入命令操作。
      root: row(
        [0.2, 0.2, 0.2, 0.2, 0.2],
        [panel('streamrates'), panel('status'), panel('messages'), panel('rc'), panel('raw')]
      )
    })
  },
  {
    id: 'serial',
    get name() {
      return t('full.full-studio.preset.serial.name');
    },
    group: '调校与诊断',
    get summary() {
      return t('full.full-studio.preset.serial.summary');
    },
    build: () => ({
      version: 1,
      name: t('full.full-studio.preset.serial.name'),
      // 两块都是「原始字节 / 终端」形态，各占一半宽度、同屏对照：左边看 nsh 回显，右边切串口或 DShot 直通。
      root: row([0.5, 0.5], [panel('console'), panel('passthrough')])
    })
  },
  {
    id: 'ros',
    get name() {
      return t('full.full-studio.preset.ros.name');
    },
    group: '调校与诊断',
    get summary() {
      return t('full.full-studio.preset.ros.summary');
    },
    build: () => ({
      version: 1,
      name: t('full.full-studio.preset.ros.name'),
      // ROS 面板内部左侧是 topic 列表、右侧才是富数据视图，需要整列高度；配一条飞控曲线做同屏对照。
      root: row([0.5, 0.5], [panel('ros'), panel('plot', plotSeries(60))])
    })
  },
  {
    id: 'debug',
    get name() {
      return t('full.full-studio.preset.debug.name');
    },
    group: '调校与诊断',
    get summary() {
      return t('full.full-studio.preset.debug.summary');
    },
    build: () => ({
      version: 1,
      name: t('full.full-studio.preset.debug.name'),
      // 左半是「看进来的字节」，右半是「改出去的参数」；ROS 与直通已各有专用预设，这里不再混入。
      root: row(
        [0.5, 0.5],
        [
          col([0.56, 0.44], [panel('raw'), panel('plot', plotSeries(60))]),
          col([0.6, 0.4], [panel('params'), panel('def-stream-rates')])
        ]
      )
    })
  },

  {
    id: 'signing',
    get name() {
      return t('full.full-studio.preset.signing.name');
    },
    group: '调校与诊断',
    get summary() {
      return t('full.full-studio.preset.signing.summary');
    },
    build: () => ({
      version: 1,
      name: t('full.full-studio.preset.signing.name'),
      // 左半边看签名状态与验证器（含密钥输入/结果明细），右半边看实时原始消息流量。
      root: row([0.5, 0.5], [panel('signing'), panel('raw')])
    })
  },

  // ------------------------------------------------------------ 配置与安全
  {
    id: 'safety',
    get name() {
      return t('full.full-studio.preset.safety.name');
    },
    group: '配置与安全',
    get summary() {
      return t('full.full-studio.preset.safety.summary');
    },
    build: () => ({
      version: 1,
      name: t('full.full-studio.preset.safety.name'),
      // 配置页集中放置飞行保护与恢复行为，避免和起飞前实时检查混在一起。
      // 同类保护参数放在连续页签里：围栏/失效保护、模式/返航、降落设置。
      root: col(
        [1, 1, 1],
        [
          row([1, 1], [panel('def-fence'), panel('def-failsafe')]),
          row([1, 1], [panel('def-flight-modes'), panel('def-rtl')]),
          panel('def-land')
        ]
      )
    })
  },
  {
    id: 'preflight',
    get name() {
      return t('full.full-studio.preset.preflight.name');
    },
    group: '配置与安全',
    get summary() {
      return t('full.full-studio.preset.preflight.summary');
    },
    build: () => ({
      version: 1,
      name: t('full.full-studio.preset.preflight.name'),
      // 与「安全设置」分工：那一页改配置，这一页只核对结果。
      // 预检显示 PreArm 判据；消息页保留其它飞控提示。操纵入口留在飞行预设。
      root: row([0.34, 0.22, 0.22, 0.22], [panel('preflight'), panel('rc'), panel('status'), panel('messages')])
    })
  },
  {
    id: 'paramcfg',
    get name() {
      return t('full.full-studio.preset.paramcfg.name');
    },
    group: '配置与安全',
    get summary() {
      return t('full.full-studio.preset.paramcfg.summary');
    },
    build: () => ({
      version: 1,
      name: t('full.full-studio.preset.paramcfg.name'),
      // 这几块都是"改一次就不再动"的配置，同屏放着是为了改完当场导出备份。
      // 固件刷写放最下面：它是同一件事的另一半——换固件之后参数要重新走一遍。
      root: col(
        [0.7, 0.3],
        [
          row(
            [0.46, 0.27, 0.27],
            [
              panel('params'),
              col([0.5, 0.5], [panel('backup'), panel('def-serial')]),
              col([0.5, 0.5], [panel('def-logging'), panel('def-notify')])
            ]
          ),
          panel('firmware')
        ]
      )
    })
  },

  // ------------------------------------------------------------ 规划与数据
  {
    id: 'planner',
    get name() {
      return t('full.full-studio.preset.planner.name');
    },
    group: '规划与数据',
    get summary() {
      return t('full.full-studio.preset.planner.summary');
    },
    build: () => ({
      version: 1,
      name: t('full.full-studio.preset.planner.name'),
      // 画航线时地图要绝对大头；右列只放两块（健康度 + 围栏绘制），
      // 围栏参数（def-fence）挪到「安全设置」——画和改是两件事，同屏三块会挤。
      // 集结点是航线的邻居（多旋翼返航备降点），与围栏同属"在地图上点出来的东西"，
      // 放在同一页省得为了标一个点切预设。
      root: row(
        [0.66, 0.34],
        [
          panel('map', { provider: 'esri-hybrid' }),
          col([0.34, 0.33, 0.33], [panel('status'), panel('fence'), panel('rally')])
        ]
      )
    })
  },
  {
    id: 'camera',
    get name() {
      return t('full.full-studio.preset.camera.name');
    },
    group: '规划与数据',
    get summary() {
      return t('full.full-studio.preset.camera.summary');
    },
    build: () => ({
      version: 1,
      name: t('full.full-studio.preset.camera.name'),
      // 云台要边看地图边点角度，所以地图给 0.6 且与它并排，不是上下叠。
      // 视频（RTSP）和云台同属「看/拍」：放在右列，调角度/按快门后立刻能看画面。
      // 交通（ADS-B / Remote ID）与作业安全相关，同列下方，需要时还能在地图上叠加标记。
      // 有地图时独立的 HUD 会被 dropHudWhenMapPresent 去掉（地图自带画中画），这里不再重复摆它。
      root: row(
        [0.6, 0.4],
        [
          panel('map', { provider: 'esri-hybrid' }),
          col([0.4, 0.35, 0.25], [panel('camera'), panel('video'), panel('traffic')])
        ]
      )
    })
  },
  {
    id: 'rtk',
    get name() {
      return t('full.full-studio.preset.rtk.name');
    },
    group: '规划与数据',
    get summary() {
      return t('full.full-studio.preset.rtk.summary');
    },
    build: () => ({
      version: 1,
      name: t('full.full-studio.preset.rtk.name'),
      // 固定解要等几十秒，所以这一页的重点是"一边看卫星一边看基线"，
      // RTK、GNSS 完整性与 NMEA 输出同列：都是接收机侧的状态/数据出口，
      // 等固定解时顺手看干扰/欺骗/RAIM，需要时把位置以 UDP NMEA 发给天线跟踪器，
      // 天线跟踪器面板则直接显示指向目标的方位角/俯仰角。
      // 面板全集新增 gnss、nmea、tracker 后归到这里；右列 5 块，份额均分。
      root: row(
        [0.64, 0.36],
        [
          panel('map', { provider: 'esri-hybrid' }),
          col(
            [0.2, 0.2, 0.2, 0.2, 0.2],
            [panel('gnss'), panel('rtk'), panel('nmea'), panel('tracker'), panel('status')]
          )
        ]
      )
    })
  },
  {
    id: 'px4-log',
    get name() {
      return t('full.full-studio.preset.px4-log.name');
    },
    group: '规划与数据',
    get summary() {
      return t('full.full-studio.preset.px4-log.summary');
    },
    build: () => ({
      version: 1,
      name: t('full.full-studio.preset.px4-log.name'),
      // 日志面板默认落在「PX4 日志」固件列表（合并本机日志目录 + QGroundControl/Logs 的 PX4 日志；按内容魔数识别，不看扩展名/来源）；
      // 两栏：log 占一半看总览/检查/曲线，plot 在右侧随时叠加原始消息曲线。
      // 不摆地图：QGC 目录里 2026 的 PX4 日志大多没有 GPS topic，空地图只会占地方；
      // 需要看航迹时切回「日志分析」预设（log + map + plot）。
      root: row(
        [0.6, 0.4],
        [panel('log', { firmware: 'px4', analysisTool: 'px4_review' }), panel('plot', plotSeries(120))]
      )
    })
  },
  {
    id: 'log',
    get name() {
      return t('full.full-studio.preset.log.name');
    },
    group: '规划与数据',
    get summary() {
      return t('full.full-studio.preset.log.summary');
    },
    build: () => ({
      version: 1,
      name: t('full.full-studio.preset.log.name'),
      // 复盘顺序：先选日志和曲线，再核对航迹；需要整理文件时切到文件管理。
      root: row(
        [0.25, 0.25, 0.25, 0.25],
        [
          panel('log', { firmware: 'ap' }),
          panel('plot', plotSeries(120)),
          panel('map', { provider: 'esri-hybrid' }),
          panel('files')
        ]
      )
    })
  }
];

/** 全部 20 套原始定义（不做发行版过滤；供 buildPresets / 测试使用） */
/**
 * 对外只给**一屏单列**版本。
 *
 * 为什么在导出处统一压平，而不是每个预设自己写单列：
 * 布局树里有 17 套手工排的比例，一套套改既容易漏，也会让「桌面怎么排」的
 * 旧知识一直留在文件里。压平只依赖一件事 —— 面板的深度优先顺序，
 * 那正是人从上往下扫的顺序。
 *
 * **压平之后还要排成一屏网格**（`toFitGrid`）：手机是横屏用的
 * （约 890×400），一列竖排会把 4 块面板各压到 90 px。网格按面板数选
 * 2–3 列 × 1–2 行，行高、列宽都按"形状类 2.5 : 逐行读类 1.5"的份额给。
 * 原本各预设里那套 0.56 / 0.22 的宽度比例是给 1920 px 桌面写的，不参与计算。
 *
 * 原来还有一组「移动端」预设（横屏两列：左地图 + 右列上下面板）。
 * 现在所有预设都是一屏网格，它们与「飞行操作」「日志分析」完全重复，所以删掉了：
 * 留着会让人以为别的预设不适合手机。
 */
/**
 * 有地图就把独立 HUD 面板去掉。
 *
 * 地图面板自带姿态仪画中画（MapPanel 里那块 148×148），同屏再摆一块 HUD
 * 面板就是**两个姿态仪**：一个跟着地形走、一个是面板，头一回看会以为是渲染重了。
 * 预设里原本就是「地图 + HUD」的搭配，加了画中画之后这个搭配重复了。
 *
 * 没有地图的预设（参数调校那几套）保留独立 HUD —— 那里它是唯一的态度指示。
 */
/**
 * 递归删掉指定类型的面板，并把只剩一个孩子的 split 折叠掉。
 * 结构与其余 share 保持不变 —— 这是"只删不重排"的实现。
 */
function stripType(node: LayoutNode, type: string): LayoutNode | null {
  if (node.kind === 'panel') return node.type === type ? null : node;
  const kept: LayoutNode[] = [];
  const sizes: number[] = [];
  node.children.forEach((child, i) => {
    const next = stripType(child, type);
    if (next === null) return;
    kept.push(next);
    sizes.push(node.sizes[i] ?? 1 / node.children.length);
  });
  if (kept.length === 0) return null;
  if (kept.length === 1) return kept[0]!;
  normalizeSizes(sizes);
  return { ...node, children: kept, sizes };
}

const stripHud = (root: LayoutNode): LayoutNode | null => stripType(root, 'hud');

export function dropHudWhenMapPresent(root: LayoutNode): LayoutNode {
  const panels: PanelNode[] = [];
  walkPanels(root, (p) => panels.push(p));
  if (!panels.some((p) => p.type === 'map')) return root;
  const kept = panels.filter((p) => p.type !== 'hud');
  if (kept.length === panels.length) return root;
  if (kept.length === 0) return root;
  // **只删不重排**：这里原来直接 createSplit(column, kept) 压成一列，
  // 于是用户存下来的自定义布局只要带地图，一刷新就被抹成单列。
  // 压平是 toFitGrid 的事，这个函数只管拿走重复的 HUD。
  const stripped = stripHud(root);
  return stripped ?? root;
}

/** 递归剔除非启用面板；空 split 返回 null，单孩子 split 折叠，多孩子份额重新归一化 */
function stripDisabled(node: LayoutNode, isEnabled: (type: string) => boolean): LayoutNode | null {
  if (node.kind === 'panel') return isEnabled(node.type) ? node : null;
  const kept: LayoutNode[] = [];
  const sizes: number[] = [];
  node.children.forEach((child, i) => {
    const next = stripDisabled(child, isEnabled);
    if (next === null) return;
    kept.push(next);
    sizes.push(node.sizes[i] ?? 1 / node.children.length);
  });
  if (kept.length === 0) return null;
  if (kept.length === 1) return kept[0]!;
  normalizeSizes(sizes);
  return { ...node, children: kept, sizes };
}

/**
 * 按发行版裁剪单套预设（纯函数）：
 *   - 面板节点不在启用集合内就剔除（只删不改类型）；
 *   - split 去掉空子节点，只剩一个孩子时折叠掉，多孩子按原份额重新归一化；
 *   - 所有面板都被裁掉的预设返回 null（整组都没有可用预设时组自然消失）；
 *   - 裁剪后仍走与 extended 相同的 dropHudWhenMapPresent → toFitGrid，产物是合法的一屏网格 LayoutDoc。
 *
 * isEnabled 由调用方给出：运行期用清单派生的 isPanelEnabled，测试可用假清单的累计集合。
 */
export function filterPresetForEdition(preset: Preset, isEnabled: (type: string) => boolean): Preset | null {
  const buildDoc = (): LayoutDoc | null => {
    const raw = preset.build();
    const filtered = stripDisabled(raw.root, isEnabled);
    if (filtered === null) return null;
    return { ...raw, root: toFitGrid(dropHudWhenMapPresent(filtered)) };
  };
  const first = buildDoc();
  if (first === null) return null;
  return clonePreset(preset, () => buildDoc() ?? first);
}

/** 按清单顺序过滤预设；元数据、组内顺序与分组归属保持不变 */
export function buildPresets(presets: readonly Preset[], isEnabled: (type: string) => boolean): Preset[] {
  const out: Preset[] = [];
  for (const preset of presets) {
    const filtered = filterPresetForEdition(preset, isEnabled);
    if (filtered !== null) out.push(filtered);
  }
  return out;
}

/** 对外只暴露当前发行版可用的预设（default extended 下全部 20 套） */
export const PRESETS: readonly Preset[] = buildPresets(RAW_PRESETS, isPanelEnabled);

export function presetById(id: string): Preset | undefined {
  return PRESETS.find((p) => p.id === id);
}

/** 按分组取预设，给下拉渲染用（组内保持声明的顺序；裁剪后只剩仍有预设的分组） */
export function presetsInGroup(group: PresetGroup): Preset[] {
  return PRESETS.filter((p) => p.group === group);
}
