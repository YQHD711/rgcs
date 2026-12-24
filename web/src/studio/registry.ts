/**
 * 面板注册表（docs/STUDIO.md §4.2）。
 *
 * highFrequency 是**契约字段**，不是元数据装饰（PITFALLS F2）：
 * 声明为 true 的面板必须在 requestAnimationFrame 里直接读 state/telemetry 的
 * Float32Array 绘制，**不许**把 20–50 Hz 的数据写进 Svelte 的 $state。
 * 面板外壳只负责挂载/尺寸/标题，数据通路完全绕过框架。
 */

import type { Component } from 'svelte';
// core 面板保持静态 import（首屏/HUD 等高频路径零额外往返）。
// 非 core 面板改为按发行版分档的动态 import，见下方 PANEL_LOADERS。
import HudPanel from './panels/HudPanel.svelte';
import MapPanel from './panels/MapPanel.svelte';
import PlotPanel from './panels/PlotPanel.svelte';
import RawPanel from './panels/RawPanel.svelte';
import TablePanel from './panels/TablePanel.svelte';
import ParamsPanel from './panels/ParamsPanel.svelte';
import ActionsPanel from './panels/ActionsPanel.svelte';
import StatusPanel from './panels/StatusPanel.svelte';
import MessagesPanel from './panels/MessagesPanel.svelte';
import RtkPanel from './panels/RtkPanel.svelte';
import GnssPanel from './panels/GnssPanel.svelte';
import SigningPanel from './panels/SigningPanel.svelte';
import { isPanelEnabled } from './edition';
import { t } from '../lib/i18n/lang.svelte.ts';

/** 所有面板统一接收的 props（外壳不关心面板内部怎么画） */
export interface PanelProps {
  config: Record<string, unknown>;
  /**
   * 本面板在布局里的 type（如 `def-rtl` / `map`）。
   *
   * 用途：让面板知道自己**是谁**。DSL 渲染器需要它——
   * `def-*` 这类面板的定义由 type 决定，不该再给用户一个能改 `config.def` 的下拉。
   */
  panelType: string;
  editing: boolean;
  panelId: string;
  /**
   * 把配置补丁写回布局（会持久化）。不需要保存状态的面板可以忽略。
   * 注意：只有**低频**的用户设置该走这里（选了哪些曲线、窗口秒数），
   * 高频数据一律不进布局。
   */
  updateConfig?: (patch: Record<string, unknown>) => void;
}

export interface PanelSpec {
  /** 稳定 id，写进布局 JSON。**永不复用、永不改语义**（参考 proto/frames.md §5 的字段纪律） */
  type: string;
  title: string;
  defaultConfig: Record<string, unknown>;
  /**
   * 静态组件（core 面板）。非 core 面板不在定义里携带组件，改由 `loader` 按需加载；
   * 所以渲染面板必须同时接受 `component` 与 `loader`（见 PanelFrame / LazyPanel）。
   */
  component?: Component<PanelProps>;
  /** 按需加载器（非 core 面板；与 component 二选一，PANELS 中每个启用项恰有其一） */
  loader?: PanelLoader;
  /** true = 高频绘制，走 rAF + Float32Array，不进响应式状态 */
  highFrequency: boolean;
  /** 还没实现的占位面板用这个标记，UI 上显示"未实现"而不是空白 */
  placeholder?: boolean;
  description?: string;
  /**
   * 面板栏分组（对应 MP 的功能区）。24 个面板平铺在一个 select 里没人找得到。
   * 分组名写死在这里而不是由 UI 猜前缀——面板与分区的对应关系是设计决定，不是推导。
   */
  group: PanelGroup;
}

/**
 * 分组。**按"什么时候用"排，不按"是什么类型"排**——
 * 用户找面板时想的是「我现在要干什么」，不是「这个面板属于哪个抽象类别」。
 *
 * 所以：
 *   - `曲线`/`3D`/`数值表` 从「飞行操作」挪到「数据与日志」——它们是看数据的工具，不是飞行操作
 *   - `PID 调参` 独占「调校」——它是一整块工作，不该和校准挤在一起
 *   - `声明式面板` 拆成「参数配置」与「机型配置」——19 个挤一个 optgroup 翻不动
 */
export type PanelGroup =
  '飞行操作' | '规划与导航' | '数据与日志' | '调校' | '传感器与执行器' | '参数与机型配置' | '声明式面板';

/** 全部分组的固定显示顺序（数组顺序 = 下拉里的顺序） */
const ALL_PANEL_GROUPS: readonly PanelGroup[] = [
  '飞行操作',
  '规划与导航',
  '数据与日志',
  '调校',
  '传感器与执行器',
  '参数与机型配置',
  '声明式面板'
];

/**
 * 已废弃的面板类型 → 现在该用哪个。
 *
 * **为什么必须有**：用户的布局存在 localStorage 里，
 * 我们把 `def-tuning` 删掉之后，他们的存档里还是 `def-tuning`，
 * 打开就是「未知面板类型」——面板是空的，数据在但用不了。
 *
 * 别名让我们能在**不改用户存档**的前提下把旧类型接住。
 * 表里的每一项都应该有理由（不是"以防万一"），否则会越积越多。
 */
export const PANEL_ALIASES: Record<string, string> = {
  // 2026-12：`def-tuning` 与 `pid` 完全重复（都是 ATC_RAT_* 的 P/I/D），
  // 而且更弱（没有 FF/FLTD、没有分层、没有滑块、值带浮点噪声）。
  // 调参统一到 `pid`，旧存档里的 `def-tuning` 自动归并过去。
  'def-tuning': 'pid',
  // 2026-12：罗盘 / 空速计 / 电池监控三块声明式面板并入「传感器校准」。
  // 校准与配置是同一件事的两半（校完还要改安装朝向、偏角、分压比），
  // 分成独立面板的结果是用户在两个面板之间来回切。
  //
  // 旧存档里仍是旧的 type，靠这三条别名接住 —— 面板头部会提示「已合并」。
  // 一处面板里出现两次 calib 也无害（各自独立实例），但下面 panelMigration.ts
  // 会在加载时把多出来的那几块换成别的面板，避免重复。
  'def-compass': 'calib',
  'def-airspeed': 'calib',
  'def-battery': 'calib',
  // 2026-12：`def-motor-test` 与 `motortest` 重复，删掉声明式那一个
  'def-motor-test': 'motortest',
  // 2026-12：通用「面板（可选定义）」删除——每份定义都已注册成独立面板类型，
  // 这个入口只会让人挑到重复项。旧布局兜到参数面板。
  panel: 'params',
  // 2026-12：电机测试并入执行器页面
  'rc-live': 'rc',
  'def-rc-input': 'rc',
  'def-motor': 'actuators',
  motortest: 'actuators'
};

/**
 * 懒加载模块的 loader 类型。Svelte 编译产物以 `default` 导出组件。
 *
 * 每个面板的真实 props 类型各不相同（有的甚至不接收 props），与下面静态面板历史上的
 * `as unknown as Component<PanelProps>` 同理：Svelte 运行时会忽略外壳多传的 props，
 * 契约由面板自己的 `$props()` 声明。断言集中在 lazyPanel 这一处，不在 35 个 loader 里重复。
 */
export type PanelLoader = () => Promise<{ default: Component<PanelProps> }>;

function lazyPanel(loader: () => Promise<{ default: unknown }>): PanelLoader {
  return loader as unknown as PanelLoader;
}

/**
 * 组件打包门控（只管哪些动态 import 进入这次构建，不管面板是否启用）。
 *
 * 这里直接读 `import.meta.env.VITE_EDITION` 而不是运行期的 EDITION_ID：Vite 构建时
 * 把这一处整个替换成字符串字面量，下面的条件因此能在打包阶段折叠，死分支里的动态
 * import 被整段摇掉。core 产物里没有 standard/extended 面板的 chunk；standard 产物里
 * 没有 extended-only 面板的 chunk。
 *
 * 回退语义与 edition.ts 的 resolveEdition 一致：未设置 / 非法 id 都按 default=extended
 * 全量打包。哪些面板属于哪一档以 editions.json 为唯一真源，由 test-edition 校验本表。
 */
const BUILD_EDITION: string | undefined = import.meta.env.VITE_EDITION;
const INCLUDE_STANDARD_PANELS = BUILD_EDITION !== 'core';
const INCLUDE_EXTENDED_PANELS = BUILD_EDITION !== 'core' && BUILD_EDITION !== 'standard';

/** standard 相对 core 新增的面板：core 构建不保留这些动态 import */
const STANDARD_PANEL_LOADERS: Readonly<Record<string, PanelLoader>> = INCLUDE_STANDARD_PANELS
  ? {
      camera: lazyPanel(() => import('./panels/CameraPanel.svelte')),
      traffic: lazyPanel(() => import('./panels/TrafficPanel.svelte')),
      nmea: lazyPanel(() => import('./panels/NmeaPanel.svelte')),
      tracker: lazyPanel(() => import('./panels/TrackerPanel.svelte')),
      fence: lazyPanel(() => import('./panels/FencePanel.svelte')),
      rally: lazyPanel(() => import('./panels/RallyPanel.svelte')),
      accelcal: lazyPanel(() => import('./panels/AccelCalibPanel.svelte')),
      compasscal: lazyPanel(() => import('./panels/CompassCalibPanel.svelte')),
      calib: lazyPanel(() => import('./panels/CalibPanel.svelte')),
      rc: lazyPanel(() => import('./panels/RcPanel.svelte')),
      airframe: lazyPanel(() => import('./panels/AirframePanel.svelte')),
      actuators: lazyPanel(() => import('./panels/ActuatorsPanel.svelte')),
      preflight: lazyPanel(() => import('./panels/PreflightPanel.svelte')),
      wizard: lazyPanel(() => import('./panels/WizardPanel.svelte')),
      backup: lazyPanel(() => import('./panels/ParamBackupPanel.svelte')),
      log: lazyPanel(() => import('./panels/LogPanel.svelte')),
      files: lazyPanel(() => import('./panels/FileManagerPanel.svelte')),
      osd: lazyPanel(() => import('./panels/OsdPanel.svelte')),
      scene3d: lazyPanel(() => import('./panels/Scene3DPanel.svelte')),
      firmware: lazyPanel(() => import('./panels/FirmwarePanel.svelte')),
      // 声明式面板共用同一个渲染器（PanelEditor），差异只在 defs/*.json；按面板粒度保留 loader
      'def-flight-modes': lazyPanel(() => import('./panels/dsl/PanelEditor.svelte')),
      'def-failsafe': lazyPanel(() => import('./panels/dsl/PanelEditor.svelte')),
      'def-fence': lazyPanel(() => import('./panels/dsl/PanelEditor.svelte')),
      'def-serial': lazyPanel(() => import('./panels/dsl/PanelEditor.svelte')),
      'def-stream-rates': lazyPanel(() => import('./panels/dsl/PanelEditor.svelte')),
      'def-logging': lazyPanel(() => import('./panels/dsl/PanelEditor.svelte')),
      'def-ekf': lazyPanel(() => import('./panels/dsl/PanelEditor.svelte')),
      'def-notify': lazyPanel(() => import('./panels/dsl/PanelEditor.svelte')),
      'def-rtl': lazyPanel(() => import('./panels/dsl/PanelEditor.svelte')),
      'def-land': lazyPanel(() => import('./panels/dsl/PanelEditor.svelte')),
      video: lazyPanel(() => import('./panels/VideoPanel.svelte'))
    }
  : {};

/** extended 相对 standard 新增的面板：core / standard 构建不保留这些动态 import */
const EXTENDED_PANEL_LOADERS: Readonly<Record<string, PanelLoader>> = INCLUDE_EXTENDED_PANELS
  ? {
      pid: lazyPanel(() => import('./panels/PidPanel.svelte')),
      spectrum: lazyPanel(() => import('./panels/SpectrumPanel.svelte')),
      streamrates: lazyPanel(() => import('./panels/StreamRatesPanel.svelte')),
      joystick: lazyPanel(() => import('./panels/JoystickPanel.svelte')),
      console: lazyPanel(() => import('./panels/ConsolePanel.svelte')),
      passthrough: lazyPanel(() => import('./panels/PassthroughPanel.svelte')),
      ros: lazyPanel(() => import('./panels/RosPanel.svelte')),
      'def-servo': lazyPanel(() => import('./panels/dsl/PanelEditor.svelte')),
      'def-relay': lazyPanel(() => import('./panels/dsl/PanelEditor.svelte'))
    }
  : {};

/** 面板 type → 按需加载器（键集合必须等于 editions.json 的 standard + extended 增量并集） */
const PANEL_LOADERS: Readonly<Record<string, PanelLoader>> = {
  ...STANDARD_PANEL_LOADERS,
  ...EXTENDED_PANEL_LOADERS
};

/**
 * 全部面板的元数据定义（extended 全量，46 项）。发行版裁剪发生在下面导出的 PANELS 视图上。
 *
 * core 面板在这里携带静态 component；其余面板的组件不进入本模块的依赖图，
 * 而是在 PANELS 中按所属档位挂上 loader（core 构建里两者都没有，因为该项不在 PANELS 中）。
 */
export const ALL_PANELS: readonly PanelSpec[] = [
  {
    type: 'hud',
    title: 'HUD',
    defaultConfig: {},
    component: HudPanel,
    highFrequency: true,
    group: '飞行操作',
    get description() {
      return t('full.full-studio.panel.hud.desc');
    }
  },
  {
    type: 'camera',
    get title() {
      return t('full.full-studio.panel.camera.title');
    },
    defaultConfig: {},
    highFrequency: false,
    group: '规划与导航',
    get description() {
      return t('full.full-studio.panel.camera.desc');
    }
  },
  {
    type: 'traffic',
    get title() {
      return t('full.full-studio.panel.traffic.title');
    },
    defaultConfig: {},
    highFrequency: false,
    group: '规划与导航',
    get description() {
      return t('full.full-studio.panel.traffic.desc');
    }
  },
  {
    type: 'nmea',
    get title() {
      return t('full.full-studio.panel.nmea.title');
    },
    defaultConfig: {},
    highFrequency: false,
    group: '规划与导航',
    get description() {
      return t('full.full-studio.panel.nmea.desc');
    }
  },
  {
    type: 'tracker',
    get title() {
      return t('full.full-studio.panel.tracker.title');
    },
    defaultConfig: {},
    highFrequency: false,
    group: '规划与导航',
    get description() {
      return t('full.full-studio.panel.tracker.desc');
    }
  },
  {
    type: 'rtk',
    get title() {
      return t('full.full-studio.panel.rtk.title');
    },
    defaultConfig: {},
    component: RtkPanel as unknown as Component<PanelProps>,
    highFrequency: false,
    group: '规划与导航',
    get description() {
      return t('full.full-studio.panel.rtk.desc');
    }
  },
  {
    type: 'gnss',
    get title() {
      return t('full.full-studio.panel.gnss.title');
    },
    defaultConfig: {},
    component: GnssPanel as unknown as Component<PanelProps>,
    highFrequency: false,
    group: '规划与导航',
    get description() {
      return t('full.full-studio.panel.gnss.desc');
    }
  },
  {
    type: 'signing',
    get title() {
      return t('full.full-studio.panel.signing.title');
    },
    defaultConfig: {},
    component: SigningPanel as unknown as Component<PanelProps>,
    highFrequency: false,
    group: '数据与日志',
    get description() {
      return t('full.full-studio.panel.signing.desc');
    }
  },
  {
    type: 'fence',
    get title() {
      return t('full.full-studio.panel.fence.title');
    },
    defaultConfig: {},
    highFrequency: false,
    group: '规划与导航',
    get description() {
      return t('full.full-studio.panel.fence.desc');
    }
  },
  {
    type: 'rally',
    get title() {
      return t('full.full-studio.panel.rally.title');
    },
    defaultConfig: {},
    highFrequency: false,
    group: '规划与导航',
    get description() {
      return t('full.full-studio.panel.rally.desc');
    }
  },
  {
    type: 'console',
    get title() {
      return t('full.full-studio.panel.console.title');
    },
    defaultConfig: {},
    highFrequency: false,
    group: '数据与日志',
    get description() {
      return t('full.full-studio.panel.console.desc');
    }
  },
  {
    type: 'passthrough',
    get title() {
      return t('full.full-studio.panel.passthrough.title');
    },
    defaultConfig: {},
    highFrequency: false,
    group: '数据与日志',
    get description() {
      return t('full.full-studio.panel.passthrough.desc');
    }
  },
  {
    type: 'ros',
    get title() {
      return t('full.full-studio.panel.ros.title');
    },
    defaultConfig: {},
    highFrequency: false,
    group: '数据与日志',
    get description() {
      return t('full.full-studio.panel.ros.desc');
    }
  },
  {
    type: 'accelcal',
    get title() {
      return t('full.full-studio.panel.accelcal.title');
    },
    defaultConfig: {},
    highFrequency: true,
    group: '传感器与执行器',
    get description() {
      return t('full.full-studio.panel.accelcal.desc');
    }
  },
  {
    type: 'compasscal',
    get title() {
      return t('full.full-studio.panel.compasscal.title');
    },
    defaultConfig: {},
    highFrequency: true,
    group: '传感器与执行器',
    get description() {
      return t('full.full-studio.panel.compasscal.desc');
    }
  },
  {
    type: 'calib',
    get title() {
      return t('full.full-studio.panel.calib.title');
    },
    defaultConfig: {},
    highFrequency: false,
    group: '传感器与执行器',
    get description() {
      return t('full.full-studio.panel.calib.desc');
    }
  },
  {
    type: 'spectrum',
    get title() {
      return t('full.full-studio.panel.spectrum.title');
    },
    defaultConfig: {},
    highFrequency: true,
    group: '调校',
    get description() {
      return t('full.full-studio.panel.spectrum.desc');
    }
  },
  {
    type: 'streamrates',
    get title() {
      return t('full.full-studio.panel.streamrates.title');
    },
    defaultConfig: {},
    highFrequency: false,
    group: '调校',
    get description() {
      return t('full.full-studio.panel.streamrates.desc');
    }
  },
  {
    type: 'pid',
    get title() {
      return t('full.full-studio.panel.pid.title');
    },
    defaultConfig: {},
    highFrequency: false,
    group: '调校',
    get description() {
      return t('full.full-studio.panel.pid.desc');
    }
  },
  {
    type: 'rc',
    get title() {
      return t('full.full-studio.panel.rc.title');
    },
    defaultConfig: {},
    highFrequency: false,
    group: '传感器与执行器',
    get description() {
      return t('full.full-studio.panel.rc.desc');
    }
  },
  {
    type: 'joystick',
    get title() {
      return t('full.full-studio.panel.joystick.title');
    },
    defaultConfig: {},
    // 不是 highFrequency：面板不上报 fps，标 true 会让标题栏一直显示 —
    highFrequency: false,
    group: '飞行操作',
    get description() {
      return t('full.full-studio.panel.joystick.desc');
    }
  },
  {
    type: 'airframe',
    get title() {
      return t('full.full-studio.panel.airframe.title');
    },
    defaultConfig: {},
    highFrequency: false,
    group: '传感器与执行器',
    get description() {
      return t('full.full-studio.panel.airframe.desc');
    }
  },
  {
    type: 'actuators',
    // 电机测试已并入这里（见下方 motortest 的注释）：装机时先分配功能、
    // 再逐个转电机确认编号与转向、再校舵盘，三件事本来就是一串动作。
    get title() {
      return t('full.full-studio.panel.actuators.title');
    },
    defaultConfig: {},
    highFrequency: false,
    group: '传感器与执行器',
    get description() {
      return t('full.full-studio.panel.actuators.desc');
    }
  },
  // `motortest` 已并入 `actuators`：电机测试只是执行器页面里的一块，
  // 单独一页会让「通道分配 → 转电机确认 → 校舵盘」这条装机顺序被切碎。
  // 旧布局由 PANEL_ALIASES 接到 actuators，panelMigration 会把整块换掉。
  {
    type: 'status',
    get title() {
      return t('full.full-studio.panel.status.title');
    },
    defaultConfig: {},
    component: StatusPanel as unknown as Component<PanelProps>,
    // 5 Hz 轮询 + 阈值判定，低频
    highFrequency: false,
    group: '飞行操作',
    get description() {
      return t('full.full-studio.panel.status.desc');
    }
  },
  {
    type: 'messages',
    get title() {
      return t('full.full-studio.panel.messages.title');
    },
    defaultConfig: {},
    component: MessagesPanel as unknown as Component<PanelProps>,
    highFrequency: false,
    group: '数据与日志',
    get description() {
      return t('full.full-studio.panel.messages.desc');
    }
  },
  {
    type: 'preflight',
    get title() {
      return t('full.full-studio.panel.preflight.title');
    },
    defaultConfig: {},
    highFrequency: false,
    group: '飞行操作',
    get description() {
      return t('full.full-studio.panel.preflight.desc');
    }
  },
  {
    type: 'wizard',
    get title() {
      return t('full.full-studio.panel.wizard.title');
    },
    defaultConfig: {},
    highFrequency: false,
    group: '参数与机型配置',
    get description() {
      return t('full.full-studio.panel.wizard.desc');
    }
  },
  {
    type: 'actions',
    get title() {
      return t('full.full-studio.panel.actions.title');
    },
    defaultConfig: {},
    // ActionsPanel 不读 config（状态在 commandFeed + telemetry 单例里），同 TablePanel 一样断言
    component: ActionsPanel as unknown as Component<PanelProps>,
    // 按钮 + 5 Hz 状态，低频
    highFrequency: false,
    group: '飞行操作',
    get description() {
      return t('full.full-studio.panel.actions.desc');
    }
  },
  {
    type: 'map',
    get title() {
      return t('full.full-studio.panel.map.title');
    },
    defaultConfig: { provider: 'amap-road' },
    component: MapPanel,
    highFrequency: true,
    group: '规划与导航',
    get description() {
      return t('full.full-studio.panel.map.desc');
    }
  },
  {
    type: 'plot',
    get title() {
      return t('full.full-studio.panel.plot.title');
    },
    // 默认就是验收用的那四条：roll/pitch/yaw 走左轴，alt_msl 走右轴
    defaultConfig: {
      series: [
        { id: 1, axis: 'left', color: '#35d07f', visible: true },
        { id: 2, axis: 'left', color: '#4aa3ff', visible: true },
        { id: 3, axis: 'left', color: '#ffb020', visible: true },
        { id: 9, axis: 'right', color: '#ff6b6b', visible: true }
      ],
      window_s: 30
    },
    component: PlotPanel,
    highFrequency: true,
    group: '数据与日志',
    get description() {
      return t('full.full-studio.panel.plot.desc');
    }
  },
  {
    type: 'raw',
    get title() {
      return t('full.full-studio.panel.raw.title');
    },
    defaultConfig: {},
    // RawPanel 不消费 props（订阅状态在 studio/rawFeed 单例里），同 TablePanel 一样断言
    component: RawPanel as unknown as Component<PanelProps>,
    // 低频（限流 ≤50 Hz，默认 20）：允许走 Svelte 响应式，但列表必须虚拟化
    highFrequency: false,
    group: '数据与日志',
    get description() {
      return t('full.full-studio.panel.raw.desc');
    }
  },
  {
    type: 'osd',
    get title() {
      return t('full.full-studio.panel.osd.title');
    },
    defaultConfig: {},
    highFrequency: false,
    group: '参数与机型配置',
    get description() {
      return t('full.full-studio.panel.osd.desc');
    }
  },
  {
    type: 'backup',
    get title() {
      return t('full.full-studio.panel.backup.title');
    },
    defaultConfig: {},
    highFrequency: false,
    group: '参数与机型配置',
    get description() {
      return t('full.full-studio.panel.backup.desc');
    }
  },
  {
    type: 'log',
    get title() {
      return t('full.full-studio.panel.log.title');
    },
    defaultConfig: {},
    // 打开一次 3.7 MB 日志只解析 38 ms，之后是静态数据，低频
    highFrequency: false,
    group: '数据与日志',
    get description() {
      return t('full.full-studio.panel.log.desc');
    }
  },
  {
    type: 'files',
    get title() {
      return t('full.full-studio.panel.files.title');
    },
    defaultConfig: {},
    highFrequency: false,
    group: '数据与日志',
    get description() {
      return t('full.full-studio.panel.files.desc');
    }
  },
  // ---- 声明式面板：每份 defs/*.json 提升成一个独立面板类型 ----
  // 好处是面板栏里能直接看到「失效保护」「电池监控」这类名字，
  // 而不是先加一个"面板"再在它的下拉里找 —— 后者没人找得到。
  // 全部共用一个渲染器（PanelEditor），差异只在 JSON。
  // `def-battery` 已并入「传感器校准」：电池电压/电流传感器的分压比与容量
  // 和「有没有校准」放在同一行，才符合装机的顺序。定义仍在 defs/battery.json，
  // 由 calib 的「电池传感器」项内嵌渲染。
  {
    type: 'def-flight-modes',
    get title() {
      return t('full.full-studio.panel.def-flight-modes.title');
    },
    defaultConfig: { def: 'flight-modes' },
    // 全部走同一个声明式渲染器：差异只在 defs/flight-modes.json
    highFrequency: false,
    group: '声明式面板',
    get description() {
      return t('full.full-studio.panel.def-flight-modes.desc');
    }
  },
  {
    type: 'def-failsafe',
    get title() {
      return t('full.full-studio.panel.def-failsafe.title');
    },
    defaultConfig: { def: 'failsafe' },
    // 全部走同一个声明式渲染器：差异只在 defs/failsafe.json
    highFrequency: false,
    group: '声明式面板',
    get description() {
      return t('full.full-studio.panel.def-failsafe.desc');
    }
  },
  // `def-compass` 已合并进「传感器校准」（calib）：
  // 校准与配置是同一件事的两半 —— 校完还要改安装朝向/偏角/融合开关。
  // 分成两个面板的结果是用户来回切，而且「校准」那个面板里看不到参数、
  // 「罗盘」那个面板里看不到校准状态。现在 calib 里每项自带「配置参数」展开，
  // 仍复用同一个声明式渲染器（defs/compass.json）。
  {
    type: 'def-fence',
    get title() {
      return t('full.full-studio.panel.def-fence.title');
    },
    defaultConfig: { def: 'fence' },
    highFrequency: false,
    group: '声明式面板',
    get description() {
      return t('full.full-studio.panel.def-fence.desc');
    }
  },
  // `def-airspeed` 同样并入「传感器校准」：空速计的校准与 ARSPD_* 参数
  // 在同一行展开，不用再开第二个面板对着看。
  // `def-tuning` 已删除：它与 `pid` 面板完全重复（都是 ATC_RAT_* 的 P/I/D），
  // 而且更弱——没有 FF/FLTD、没有按控制环分层、没有滑块、值还带浮点噪声
  // （`0.10499999672`）。调参只留 `pid` 一个入口，避免「两个地方都能改同一批参数」。
  // `def-motor-test` 已删除：它发的就是一条 DO_MOTOR_TEST，而 `motortest`
  // （MotorTestPanel）把同一件事做得更全（强制勾选「桨已拆除」、单电机/顺序测试、
  // 逐个电机确认转向）。两个入口干同一件事，用户只会困惑该点哪个。
  {
    type: 'def-serial',
    get title() {
      return t('full.full-studio.panel.def-serial.title');
    },
    defaultConfig: { def: 'serial' },
    highFrequency: false,
    group: '声明式面板',
    get description() {
      return t('full.full-studio.panel.def-serial.desc');
    }
  },
  {
    type: 'def-stream-rates',
    // 与 `streamrates`（流速率：目标/实际）区分开：那一个按 MAV_CMD_SET_MESSAGE_INTERVAL
    // 逐条下发并看实测 Hz，这一个写飞控参数（SRx_ / MAVn_），只在开机时预置。
    get title() {
      return t('full.full-studio.panel.def-stream-rates.title');
    },
    defaultConfig: { def: 'stream-rates' },
    highFrequency: false,
    group: '声明式面板',
    get description() {
      return t('full.full-studio.panel.def-stream-rates.desc');
    }
  },
  {
    type: 'def-logging',
    get title() {
      return t('full.full-studio.panel.def-logging.title');
    },
    defaultConfig: { def: 'logging' },
    highFrequency: false,
    group: '声明式面板',
    get description() {
      return t('full.full-studio.panel.def-logging.desc');
    }
  },
  {
    type: 'def-ekf',
    // 面板栏里给中性名字：AP 叫 EKF3、PX4 叫 EKF2，面板头会按当前固件细分
    // （见 PanelEditor 的 px4Title），这里写死哪一个都会在另一边误导。
    get title() {
      return t('full.full-studio.panel.def-ekf.title');
    },
    defaultConfig: { def: 'ekf' },
    highFrequency: false,
    group: '声明式面板',
    get description() {
      return t('full.full-studio.panel.def-ekf.desc');
    }
  },
  {
    type: 'def-notify',
    get title() {
      return t('full.full-studio.panel.def-notify.title');
    },
    defaultConfig: { def: 'notify' },
    highFrequency: false,
    group: '声明式面板',
    get description() {
      return t('full.full-studio.panel.def-notify.desc');
    }
  },
  // 「姿态控制」（def-attitude / 角度环增益）**已删除**：它与「PID 调参」面板重复 ——
  // 调角度环必然要连速率环一起看，分成两个面板只会让飞手来回切。
  // 旧存档里的 def-attitude 由 studio/panelMigration.ts 换成 pid，不会留空白块。
  {
    type: 'def-rtl',
    get title() {
      return t('full.full-studio.panel.def-rtl.title');
    },
    defaultConfig: { def: 'rtl' },
    highFrequency: false,
    group: '声明式面板',
    get description() {
      return t('full.full-studio.panel.def-rtl.desc');
    }
  },
  {
    type: 'def-servo',
    get title() {
      return t('full.full-studio.panel.def-servo.title');
    },
    defaultConfig: { def: 'servo' },
    highFrequency: false,
    group: '声明式面板',
    get description() {
      return t('full.full-studio.panel.def-servo.desc');
    }
  },
  {
    type: 'def-relay',
    get title() {
      return t('full.full-studio.panel.def-relay.title');
    },
    defaultConfig: { def: 'relay' },
    highFrequency: false,
    group: '声明式面板',
    get description() {
      return t('full.full-studio.panel.def-relay.desc');
    }
  },
  {
    type: 'def-land',
    get title() {
      return t('full.full-studio.panel.def-land.title');
    },
    defaultConfig: { def: 'land' },
    highFrequency: false,
    group: '声明式面板',
    get description() {
      return t('full.full-studio.panel.def-land.desc');
    }
  },
  // 通用 `panel`（面板（可选定义））已删除。
  //
  // 它的用途是「面板内部再选一份定义」，但每份 defs 早就各自注册成独立面板类型了
  // （面板栏里直接按名字挑），所以这个入口只剩两个坏处：
  //   1. 面板栏里多一个说不清是什么的条目；
  //   2. 下拉里能挑到已经被合并走的定义（罗盘/空速/电池/电机测试），
  //      正是这轮合并要消掉的重复。
  //
  // 旧布局里的 `panel` 由 PANEL_ALIASES 兜到 `params`（参数面板能看能改所有参数），
  // 并由 panelMigration 换成正式类型。
  {
    type: 'scene3d',
    get title() {
      return t('full.full-studio.panel.scene3d.title');
    },
    defaultConfig: {},
    highFrequency: true,
    group: '规划与导航',
    get description() {
      return t('full.full-studio.panel.scene3d.desc');
    }
  },
  {
    type: 'params',
    get title() {
      return t('full.full-studio.panel.params.title');
    },
    defaultConfig: {},
    // ParamsPanel 不消费 props（数据在 studio/paramsFeed 单例里），同 TablePanel 一样断言
    component: ParamsPanel as unknown as Component<PanelProps>,
    // 5855 行虚拟滚动 + 10 Hz 轮询，低频面板
    highFrequency: false,
    group: '参数与机型配置',
    // 等于「全部参数」面板：不需要单独的配置面板，全量列表 + 搜索就是它
    get description() {
      return t('full.full-studio.panel.params.desc');
    }
  },
  {
    type: 'firmware',
    get title() {
      return t('full.full-studio.panel.firmware.title');
    },
    defaultConfig: {},
    // 数据在 studio/firmwareFeed 单例里；组件不消费 props（同 params/table）
    // 150 ms 轮询的是「任务进度」，不是遥测：低频面板，但必须实时反应
    highFrequency: false,
    group: '参数与机型配置',
    get description() {
      return t('full.full-studio.panel.firmware.desc');
    }
  },
  {
    type: 'table',
    get title() {
      return t('full.full-studio.panel.table.title');
    },
    defaultConfig: {},
    // TablePanel 不消费任何 props（它就是现成的 TelemetryPanel），
    // 所以它的组件类型是 Component<{}>，与 Component<PanelProps> 不兼容。
    // 这里断言一次：Svelte 运行时会忽略外壳多传的 config/panelId，
    // 比"为了通过类型检查硬加一个没用的 $props()"更诚实。
    component: TablePanel as unknown as Component<PanelProps>,
    // 5 Hz 的纯文本面板，允许走响应式（与 PITFALLS F2 不冲突：低频）
    highFrequency: false,
    group: '数据与日志',
    get description() {
      return t('full.full-studio.panel.table.desc');
    }
  },
  {
    type: 'video',
    get title() {
      return t('full.full-studio.panel.video.title');
    },
    defaultConfig: {},
    // VideoPanel 不消费 config（数据在 studio/videoFeed + 独立 /video/ws 单例里），同 table/params 一样断言。
    // Canvas 自绘且每帧变化（frame→drawImage），不走遥测 Float32Array；fps/分辨率每 500ms 才镜像进 UI，
    // 解码帧率经 fpsBus 上报给外壳标题栏。不向 $state 写每帧数据。
    highFrequency: true,
    group: '数据与日志',
    get description() {
      return t('full.full-studio.panel.video.desc');
    }
  }
];

/**
 * 给启用的非 core 面板挂上本档位保留的 loader。
 * 正常情况下每个启用项恰有 component / loader 之一；两者皆无只可能来自 loader 表漏项
 * （test-edition 会按 editions.json 的增量分档逐档校验），此时 PanelFrame 显示不可用提示。
 */
function withPanelLoader(spec: PanelSpec): PanelSpec {
  if (spec.component !== undefined) return spec;
  const loader = PANEL_LOADERS[spec.type];
  if (loader === undefined) return spec;
  // 保留 accessor（title/description 用 getter 按当前语言求值），不要展开成快照。
  const copy = Object.create(Object.getPrototypeOf(spec), Object.getOwnPropertyDescriptors(spec)) as PanelSpec;
  Object.defineProperty(copy, 'loader', { value: loader, enumerable: true, writable: true, configurable: true });
  return copy;
}

/** 当前发行版启用的面板（按清单累计集合过滤；未设置 VITE_EDITION 时为 extended 全量） */
export const PANELS: readonly PanelSpec[] = ALL_PANELS.filter((p) => isPanelEnabled(p.type)).map(withPanelLoader);

/** 分组顺序保持固定，但只保留实际有启用面板的组（裁剪版不出现空分组） */
export const PANEL_GROUPS: readonly PanelGroup[] = ALL_PANEL_GROUPS.filter((g) => PANELS.some((p) => p.group === g));

/** 只有启用面板进入索引；禁用类型查不到，别名也不会把它接回来 */
const BY_TYPE = new Map<string, PanelSpec>(PANELS.map((p) => [p.type, p]));

/**
 * 沿别名链一路解到底，带环保护。
 *
 * 别名表里**有链**：`def-motor-test → motortest → actuators`（先并入 motortest，
 * 后来 motortest 又并入 actuators）。只解一跳的话，旧存档里的 `def-motor-test`
 * 会落到一个已经不存在的 `motortest` 上，`getPanel` 返回 undefined ——
 * 面板是一块空白，而 `panelMigration` 又只在「布局被写回」时才会跑到。
 *
 * 环保护：表是手写的，`a → b → a` 这种笔误会让解析死循环。撞到已见过的节点就停。
 */
export function resolveAlias(type: string): string {
  const seen = new Set<string>([type]);
  let cur = type;
  for (;;) {
    const next = PANEL_ALIASES[cur];
    if (next === undefined || seen.has(next)) return cur;
    seen.add(next);
    cur = next;
  }
}

export function getPanel(type: string): PanelSpec | undefined {
  const direct = BY_TYPE.get(type);
  if (direct !== undefined) return direct;
  // 旧存档里的类型名：沿别名链查到现在的面板
  return BY_TYPE.get(resolveAlias(type));
}

/**
 * 这个类型是不是「已废弃但能自动接住」的。
 * 面板头部用它提示一句「已合并到 PID 调参」，
 * 让用户知道自己的布局被改过、为什么。
 *
 * 返回的是**链的终点**（真实存在的面板类型），不是第一跳 ——
 * 提示「已合并到 motortest」而 motortest 早就没了，比不提示更糟。
 */
export function aliasOf(type: string): string | undefined {
  const to = resolveAlias(type);
  return to === type ? undefined : to;
}

const PANEL_GROUP_KEYS: Record<PanelGroup, string> = {
  飞行操作: 'full.full-studio.panelGroup.flightOps',
  规划与导航: 'full.full-studio.panelGroup.planningNav',
  数据与日志: 'full.full-studio.panelGroup.dataLogs',
  调校: 'full.full-studio.panelGroup.tuning',
  传感器与执行器: 'full.full-studio.panelGroup.sensorsActuators',
  参数与机型配置: 'full.full-studio.panelGroup.paramsAirframe',
  声明式面板: 'full.full-studio.panelGroup.declarative'
};

/** 分组值是稳定逻辑值；下拉里展示时按当前语言取标签。 */
export function panelGroupLabel(group: PanelGroup): string {
  return t(PANEL_GROUP_KEYS[group] as never);
}

export function panelTitle(type: string): string {
  return BY_TYPE.get(type)?.title ?? BY_TYPE.get(resolveAlias(type))?.title ?? type;
}

/** 未知类型降级成第一个面板，避免导入一个别人写的布局后整页白屏 */
export function fallbackType(type: string): string {
  return BY_TYPE.has(type) ? type : PANELS[0].type;
}
