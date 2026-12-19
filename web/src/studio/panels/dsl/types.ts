/**
 * 面板声明式 DSL 的类型（docs/PANEL_DSL.md §2/§3/§5）。
 *
 * 铁律：**一个渲染器 + N 份 JSON 定义**。任何"只给某个面板写的一次性界面代码"
 * 都是对 §1 的违背（那也是 MP 61 个手写面板失控的起点）。
 *
 * 字段类型只有 6 种、联动操作符只有 5 个（§3/§5 明文规定"多一种都要论证"）。
 */

/** §3：只有这六种，多一种都要先论证 */
/** §3.1：第七种是 action —— 它不读写参数，而是发 MAV_CMD 并等 ACK */
export type ItemType = 'number' | 'enum' | 'bitmask' | 'bool' | 'string' | 'readonly' | 'action';

/** action 的参数表单项：key 直接就是 param1..param7 */
export interface ActionInputDef {
  key: string;
  label: string;
  type: 'number' | 'enum';
  min?: number;
  max?: number;
  step?: number;
  default?: number;
  /** enum 时的选项（例如油门类型 0=百分比 1=PWM） */
  values?: { value: number; text: string }[];
}

/**
 * §5：联动条件。**只有这五个操作符，不做表达式引擎**。
 * 语义：cond 成立 → 该项可用；不成立 → 禁用（不是隐藏，隐藏会让人以为参数不存在）。
 */
export interface CondDef {
  /** 监听哪个参数 */
  param: string;
  eq?: number | string;
  neq?: number | string;
  in?: (number | string)[];
  gt?: number;
  lt?: number;
  /**
   * **按位判断**：检查 param 的第 bit 位。
   *
   * 为什么需要这个操作符：位掩码类参数（FENCE_TYPE / BATT_MONITOR / FS_OPTIONS）
   * 的依赖关系本质是"某一位开没开"，用 eq/neq 表达只能穷举所有组合。
   * 例：围栏半径只在 "FENCE_TYPE 的 bit1（圆形围栏）开着" 时才有意义，
   * 而 FENCE_TYPE 可能是 2 / 3 / 6 / 7 …（任意组合），没法用 neq 0 表达。
   */
  bit?: number;
  /** bit 位的期望值，默认 1（开着） */
  bitIs?: 0 | 1;
}

/**
 * 一条前置条件。语义：`param` 的当前值必须满足 `op`，否则本次写入被拒绝。
 * 与 CondDef 复用同一套操作符（五个，不做表达式引擎）。
 */
export interface RequireDef extends CondDef {
  /** 拒绝时给用户看的原文，**不允许省略**——只说"条件不满足"等于没说 */
  reason: string;
}

export interface ItemDef {
  /** 飞控提供新版米制参数时使用完整的新定义。 */
  metric?: ItemDef;
  /** 参数名（MAVLink/pdef 原名，绝不用显示名做逻辑，PITFALLS C3） */
  param: string;
  type: ItemType;
  /** 以下字段是 pdef 给不了的"显示层补充"；能给的一律从 meta 取 */
  unit?: string;
  min?: number;
  max?: number;
  step?: number;
  decimals?: number;
  max_len?: number;
  /** 覆盖 pdef 的 human_name（少用） */
  label?: string;
  /** 补充说明（pdef 的 documentation 之外的一句话） */
  help?: string;
  cond?: CondDef;
  /**
   * **写入前校验**（与 cond 不同）：cond 只决定"能不能编辑"，
   * requires 决定"这个值写下去会不会造成矛盾配置"。
   *
   * 例子：FENCE_RADIUS > 0 但 FENCE_TYPE 不含圆形位 —— 半径写了也不生效，
   * 用户会以为围栏设好了。这种要在写入前拦住并说明原因。
   */
  requires?: RequireDef[];
  /** 与某些取值互斥的选项（例如同一通道不能同时给两个功能） */
  conflicts?: RequireDef[];
  /**
   * **覆盖 pdef 的位标签**。
   *
   * 为什么需要：pdef 是外部数据，版本可能与固件不符。
   * 例如 FENCE_TYPE 的枚举组合可能缺少最低高度位。
   *
   * 这里写了就以这里为准，并在 UI 上标注"来自面板定义"，
   * 免得以后有人以为是 pdef 的。
   */
  bits?: { bit: number; text: string }[];
  /**
   * **覆盖 pdef 的枚举值**。
   *
   * 为什么需要：pdef 对同一组参数的定义可能不一致。
   * 实测 FLTMODE1 有完整的 0..27 枚举，而 FLTMODE2..6 在 pdef 里是自闭合的
   * （既没有 values 也没有 Range）——但它们语义上完全一样。
   *
   * 与 `bits` 是平行的两套覆盖，各管一种字段类型。
   */
  values?: { value: number; text: string }[];
  // ---- §3.1 action 专用 ----
  /** 二次确认原文，**不允许省略** */
  danger?: string;
  confirm?: string;
  /** MAV_CMD id；白名单在服务端，这里只声明意图 */
  command?: number;
  inputs?: ActionInputDef[];
}

export interface GroupDef {
  title: string;
  items?: ItemDef[];
  /**
   * 生成器：多实例参数（PITFALLS D3）。本期只实现 multi_instance，
   * 且明确"只生成名字，不猜分组"（§4）。
   */
  generator?: {
    kind: 'multi_instance';
    prefix: string;
    suffixes: string[];
    instances: number[];
  };
}

export interface PanelDef {
  /**
   * 面板级说明（非危险性）。用于说明"这些参数在你机型上可能不存在"这类前提。
   * 与 danger 分开：danger 是"改错会出事故"，note 是"你可能看不到东西，那是对的"。
   */
  note?: string;
  /** 稳定 id；永不用显示名做逻辑（PITFALLS C3） */
  id: string;
  title: string;
  /**
   * PX4 下的标题（可选）。
   *
   * 有些面板在两边的**名字本来就不一样**：EKF 在 ArduPilot 叫 EKF3、在 PX4 叫 EKF2，
   * 同一个面板标题写死成「EKF3 状态估计」，PX4 用户看到的就是错的。
   * 没写这个字段就沿用 title（大多数面板两边同名）。
   */
  px4Title?: string;
  /** 适用机型；不匹配时面板置灰而不是隐藏（§2） */
  vehicle?: string;
  /** §6：每个面板都必须有危险提示 */
  danger: string;
  groups: GroupDef[];
  /**
   * **PX4 上的参数分组**（结构同 groups，参数名换成 PX4 的）。
   *
   * 为什么是「可选字段」而不是「改 groups」：19 个 JSON 里全是 ArduPilot 的参数名，
   * 而两边的对应关系**只有部分面板查得清**。有对应关系的面板写这一份，
   * PX4 下就用它渲染；没写的继续显示「ArduPilot 专用」提示 ——
   * 编一份不存在的对应关系比说「这里做不到」更危险。
   *
   * 铁律：这里的每个 param 都必须出现在 data/px4-params-1.18.txt 里，
   * 由 scripts/check-px4-params.mjs 逐条校验（包括 cond / requires / conflicts 里的参数名）。
   */
  px4Groups?: GroupDef[];
  /** PX4 下的面板说明（替代 note；用于讲清两边的差异，例如 GF_* 没有总开关） */
  px4Note?: string;
  /**
   * **同一个固件换了参数名**时的替代分组（结构同 groups）。
   *
   * 与 `px4Groups` 的区别：那个按「飞控家族」选，这个按「飞控上到底有没有这些参数」选。
   * 典型例子：ArduPilot 4.7 把流控参数 `SR0_/SR1_` 改名成 `MAV1_/MAV2_` ——
   * 同一个 ArduCopter，老固件只有前者、新固件只有后者。
   *
   * 选哪一套由渲染器判定（主 groups 一个值都读不到、而 altGroups 有值 → 用 altGroups），
   * 定义里不需要写版本号：我们拿不到可靠的固件次版本，而「参数在不在」是直接证据。
   */
  altGroups?: GroupDef[];
}
