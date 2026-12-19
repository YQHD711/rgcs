/**
 * 预设布局。**按场景挑面板，不是把所有面板塞满**。
 *
 * 22 套预设按真实任务拆分。默认是单面板分页，因此面板声明顺序就是页签顺序和默认首屏；切到总览时再统一排成网格。
 *
 * 预设优先展示当前任务最常用的面板，减少分页寻找；相互重复或跨任务的面板留给专用预设。
 * 预设数量与 id 是持久化契约，调整组合时保持稳定。
 *
 * 面板全集共 51 个，这份清单保证**每一个都在某个预设里有归属场景**——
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

/** 完整的 22 套预设定义（不做任何发行版过滤；供 buildPresets / 测试使用） */
export const RAW_PRESETS: readonly Preset[] = [
  // ---------------------------------------------------------------- 飞行操作
  {
    id: 'flight',
    name: '飞行',
    group: '飞行操作',
    summary: '飞行任务：先看地图与航线，再切飞行操作、飞控状态、曲线或地面虚拟摇杆',
    build: () => ({
      version: 1,
      name: '飞行',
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
    name: '姿态与 3D',
    group: '飞行操作',
    summary: '姿态诊断：3D 机体、姿态曲线、HUD 与数值表，按图形到数据逐项核对',
    build: () => ({
      version: 1,
      name: '姿态与 3D',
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
    name: '装机检查',
    group: '装机与校准',
    summary: '新机首次上电：按向导校准传感器、核对遥控与健康状态，再排查飞控消息和 OSD',
    build: () => ({
      version: 1,
      name: '装机检查',
      // 默认先打开向导；随后按传感器校准、遥控输入、状态、飞控消息的装机顺序检查。
      root: row(
        [0.2, 0.2, 0.2, 0.2, 0.1, 0.1],
        [panel('wizard'), panel('calib'), panel('rc'), panel('status'), panel('messages'), panel('osd')]
      )
    })
  },
  {
    id: 'hardware',
    name: '执行器与机架',
    group: '装机与校准',
    summary: '拆桨装机台：选择机架、核对遥控输入与输出映射，再检查执行器和电机参数',
    build: () => ({
      version: 1,
      name: '执行器与机架',
      // 三列各 2 块以内：机架（示意图要看形状）给窄一点，
      // 执行器最宽——它有通道列表 + 逐个转电机的按钮，挤了就会点错电机。
      root: row(
        [0.26, 0.36, 0.38],
        [
          panel('airframe'),
          col([0.5, 0.5], [panel('rc'), panel('def-rc-input')]),
          col([0.62, 0.38], [panel('actuators'), panel('def-motor')])
        ]
      )
    })
  },
  {
    id: 'servo-relay',
    name: '舵机与继电器',
    group: '装机与校准',
    summary: '舵机与继电器：改完输出映射后核对舵面行程、GPIO 引脚和上电状态',
    build: () => ({
      version: 1,
      name: '舵机与继电器',
      // 舵机（SERVO1–32）与继电器（RELAY1–16）各自是一张长参数表，和机架/遥控挤在
      // 「执行器与机架」里会超过每屏 6 块的上限；单开一页，旁边放执行器页面用来改完立刻验证。
      root: row([0.28, 0.42, 0.3], [panel('actuators'), panel('def-servo'), panel('def-relay')])
    })
  },
  {
    id: 'sensors',
    name: '传感器调校',
    group: '装机与校准',
    summary: '传感器校准：先看健康状态，再校准并核对 EKF 与飞控消息速率',
    build: () => ({
      version: 1,
      name: '传感器调校',
      // 校准面板独占中间（它内部是"每项一行 + 展开参数"，本来就需要高度），
      // 左右各 2 块以内的结果面板。原来这一页 9 块，每块 600×280，等于什么都看不清。
      root: row(
        [0.26, 0.48, 0.26],
        [panel('status'), panel('calib'), col([0.5, 0.5], [panel('def-ekf'), panel('def-stream-rates')])]
      )
    })
  },
  {
    id: 'imu',
    name: 'IMU 校准引导',
    group: '装机与校准',
    summary: '传感器校准引导：按面完成加速度计校准，再检查罗盘轨迹覆盖度',
    build: () => ({
      version: 1,
      name: 'IMU 校准引导',
      // 这两块都是"看图形照着摆"的面板（立方体 / 半球轨迹），
      // 对半分正好各 950 px；三列反而会让姿态图形小到分不清面。
      root: row([0.5, 0.5], [panel('accelcal'), panel('compasscal')])
    })
  },

  // ------------------------------------------------------------ 调校与诊断
  {
    id: 'tuning',
    name: '参数调校',
    group: '调校与诊断',
    summary: 'PID 调参：先进入姿态环控制器，再查找其它参数并核对 EKF 与消息速率',
    build: () => ({
      version: 1,
      name: '参数调校',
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
    name: '振动与频谱',
    group: '调校与诊断',
    summary: '振动排查：先看频谱峰值，再用长窗曲线对照状态与飞控告警',
    build: () => ({
      version: 1,
      name: '振动与频谱',
      // 频谱图横轴是频率，越宽越好；曲线给 60 s 窗口配合看"什么时候振"。
      root: row(
        [0.44, 0.32, 0.24],
        [panel('spectrum'), panel('plot', plotSeries(60)), col([0.6, 0.4], [panel('status'), panel('messages')])]
      )
    })
  },
  {
    id: 'link',
    name: '链路诊断',
    group: '调校与诊断',
    summary: '链路诊断：先比目标与实际消息流率，再看状态、飞控告警、遥控输入和原始帧',
    build: () => ({
      version: 1,
      name: '链路诊断',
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
    name: '串口与直通',
    group: '调校与诊断',
    summary: '串口与电调维护：并排使用飞控 nsh 终端和串口 / DShot 直通',
    build: () => ({
      version: 1,
      name: '串口与直通',
      // 两块都是「原始字节 / 终端」形态，各占一半宽度、同屏对照：左边看 nsh 回显，右边切串口或 DShot 直通。
      root: row([0.5, 0.5], [panel('console'), panel('passthrough')])
    })
  },
  {
    id: 'ros',
    name: 'ROS 2 数据',
    group: '调校与诊断',
    summary: 'ROS 2 联调：查看图像、栅格、激光、点云与诊断，并对照飞控曲线',
    build: () => ({
      version: 1,
      name: 'ROS 2 数据',
      // ROS 面板内部左侧是 topic 列表、右侧才是富数据视图，需要整列高度；配一条飞控曲线做同屏对照。
      root: row([0.5, 0.5], [panel('ros'), panel('plot', plotSeries(60))])
    })
  },
  {
    id: 'debug',
    name: '调试分析',
    group: '调校与诊断',
    summary: '飞控调试：从原始消息和遥测曲线定位问题，再查看参数与速率设置',
    build: () => ({
      version: 1,
      name: '调试分析',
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
    name: 'MAVLink 签名',
    group: '调校与诊断',
    summary: 'MAVLink 签名：先核对签名状态，再对照离线验签结果和实时原始消息',
    build: () => ({
      version: 1,
      name: 'MAVLink 签名',
      // 左半边看签名状态与验证器（含密钥输入/结果明细），右半边看实时原始消息流量。
      root: row([0.5, 0.5], [panel('signing'), panel('raw')])
    })
  },

  // ------------------------------------------------------------ 配置与安全
  {
    id: 'safety',
    name: '安全设置',
    group: '配置与安全',
    summary: '飞行安全配置：围栏、失效保护、模式切换、返航与降落参数',
    build: () => ({
      version: 1,
      name: '安全设置',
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
    name: '起飞前检查',
    group: '配置与安全',
    summary: '起飞前：核对预检清单、遥控输入、实时状态与飞控提示；操纵控制留在飞行页',
    build: () => ({
      version: 1,
      name: '起飞前检查',
      // 与「安全设置」分工：那一页改配置，这一页只核对结果。
      // 预检显示 PreArm 判据；消息页保留其它飞控提示。操纵入口留在飞行预设。
      root: row([0.34, 0.22, 0.22, 0.22], [panel('preflight'), panel('rc'), panel('status'), panel('messages')])
    })
  },
  {
    id: 'paramcfg',
    name: '参数与备份',
    group: '配置与安全',
    summary: '飞控配置收尾：配置参数、串口和机载日志，完成后导出参数备份并按需刷写固件',
    build: () => ({
      version: 1,
      name: '参数与备份',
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
    name: '规划',
    group: '规划与数据',
    summary: '任务规划：在地图编辑航线、围栏和集结点，再核对飞控状态与上传结果',
    build: () => ({
      version: 1,
      name: '规划',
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
    name: '相机与云台',
    group: '规划与数据',
    summary: '相机任务：地图定位目标，调整云台并同时检查 RTSP 实时画面',
    build: () => ({
      version: 1,
      name: '相机与云台',
      // 云台要边看地图边点角度，所以地图给 0.6 且与它并排，不是上下叠。
      // 视频（RTSP）和云台同属「看/拍」：放在右列下半，调角度/按快门后立刻能看画面。
      // 有地图时独立的 HUD 会被 dropHudWhenMapPresent 去掉（地图自带画中画），这里不再重复摆它。
      root: row(
        [0.6, 0.4],
        [panel('map', { provider: 'esri-hybrid' }), col([0.5, 0.5], [panel('camera'), panel('video')])]
      )
    })
  },
  {
    id: 'rtk',
    name: '差分定位',
    group: '规划与数据',
    summary: 'RTK 作业：地图定位，先检查 GNSS 完整性，再看差分链路与飞控状态',
    build: () => ({
      version: 1,
      name: '差分定位',
      // 固定解要等几十秒，所以这一页的重点是"一边看卫星一边看基线"，
      // RTK 与 GPS 完整性同列：两者都是接收机侧的状态，等固定解时顺手看干扰/欺骗/RAIM。
      // 面板全集新增 gnss 后归到这里（与 rtk 同属接收机状态）；右列 3 块，份额均分。
      root: row(
        [0.64, 0.36],
        [
          panel('map', { provider: 'esri-hybrid' }),
          col([0.34, 0.33, 0.33], [panel('gnss'), panel('rtk'), panel('status')])
        ]
      )
    })
  },
  {
    id: 'px4-log',
    name: 'PX4 日志回顾',
    group: '规划与数据',
    summary: 'PX4 飞行日志：打开本机或 QGroundControl 日志后，查看自动回顾并叠加长窗曲线',
    build: () => ({
      version: 1,
      name: 'PX4 日志回顾',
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
    name: '日志分析',
    group: '规划与数据',
    summary: '飞行日志复盘：先选日志查看曲线，再核对航迹；需要整理文件时切到文件管理',
    build: () => ({
      version: 1,
      name: '日志分析',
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

/** 全部 22 套原始定义（不做发行版过滤；供 buildPresets / 测试使用） */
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
  return {
    ...preset,
    build: () => buildDoc() ?? first
  };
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

/** 对外只暴露当前发行版可用的预设（default extended 下全部 22 套） */
export const PRESETS: readonly Preset[] = buildPresets(RAW_PRESETS, isPanelEnabled);

export function presetById(id: string): Preset | undefined {
  return PRESETS.find((p) => p.id === id);
}

/** 按分组取预设，给下拉渲染用（组内保持声明的顺序；裁剪后只剩仍有预设的分组） */
export function presetsInGroup(group: PresetGroup): Preset[] {
  return PRESETS.filter((p) => p.group === group);
}
