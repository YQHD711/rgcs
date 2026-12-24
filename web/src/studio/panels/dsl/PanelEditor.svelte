<script lang="ts">
  /**
   * DSL 渲染器（docs/PANEL_DSL.md）。
   *
   * **一个渲染器 + N 份 JSON**：这个文件里没有任何"某个面板专属"的界面代码，
   * 所有差异都来自 defs/*.json。代码评审时可以 grep：面板目录下不该出现硬编码的字段名。
   *
   * 写入路径（§6）：params.set → 服务端串行队列 → params.ack(id, status, value, error)。
   * 每条 item 自己显示状态（发送中/成功/失败+原因），失败文案落在那一行，不弹全局提示。
   */
  import SensorMounts from '../SensorMounts.svelte';
  import { sensorMounts, type Mount, type MountField } from '../../sensorMounts';
  import { readAutopilot } from '../../../lib/vehicleMode';
  import { calibrationBlock } from '../../calibrationGuard';
  import { onMount } from 'svelte';
  import Note from '../../Note.svelte';
  import { currentLocale, enumText, paramText, t } from '../../../lib/i18n/lang.svelte';
  import type { MessageKey, MessageParams } from '../../../lib/i18n/translate';
  import InlineMd from '../../InlineMd.svelte';
  import ArduPilotOnly from '../ArduPilotOnly.svelte';
  import { isPx4Now } from '../../autopilotStore.svelte';
  import type { PanelDef, ItemDef, CondDef, GroupDef, ActionInputDef } from '../dsl/types';
  import { defText } from './defs-i18n';
  import { commandState, sendCommand } from '../../commandFeed';
  import {
    acquireParams,
    reportedParameterNames,
    clearWriteState,
    getParamMeta,
    getParamValue,
    paramsState,
    shortestF32,
    submitWrite,
    parameterSession,
    onWriteSettled,
    isWriteBusy,
    writeStateOf,
    type WriteState
  } from '../../paramsFeed';

  /** 这几种 type 的 `param` 才真的是参数名（与 scripts/check-dsl-types.mjs 保持一致） */
  const PARAM_TYPES = new Set(['number', 'enum', 'bool', 'bitmask']);

  /** 存 key + 参数（或原样错误）而不是译文：切换语言时界面可即时更新。 */
  type UiMsg = { key: MessageKey; params?: MessageParams } | { raw: string };
  function msgText(m: UiMsg | null | undefined): string {
    if (m === null || m === undefined) return '';
    // raw 现在只来自面板定义里的 requires/conflicts.reason：原文存的是中文，显示时按当前 locale 查映射。
    return 'raw' in m ? defText(m.raw, currentLocale()) : t(m.key, m.params);
  }

  const defModules = import.meta.glob('../defs/*.json', { eager: true }) as Record<string, { default: PanelDef }>;

  const ALL_DEFS: PanelDef[] = Object.values(defModules)
    .map((m) => m.default)
    .sort((a, b) => a.id.localeCompare(b.id));
  const DEF_BY_ID = new Map<string, PanelDef>(ALL_DEFS.map((d) => [d.id, d]));

  /**
   * 已被别的面板**吸收**的定义：仍然可以被内嵌渲染（calib 就是这么用
   * compass / airspeed / battery 三份的），但**不出现在通用面板的「选定义」下拉里**。
   *
   * 不这么做的话，那个下拉里会同时存在「电池监控」和已经把它包进去的
   * 「传感器校准」，用户按名字挑只会挑到重复入口 —— 正是这次合并要消掉的东西。
   */
  const MERGED_DEFS = new Set(['compass', 'airspeed', 'battery', 'motor-test']);
  const SELECTABLE_DEFS = ALL_DEFS.filter((d) => !MERGED_DEFS.has(d.id));

  interface Props {
    config: Record<string, unknown>;
    editing: boolean;
    panelId: string;
    /** 布局里的面板类型（如 `def-rtl`）；决定定义是否可切换 */
    panelType?: string;
    updateConfig?: (patch: Record<string, unknown>) => void;
  }
  let { config, panelType = '', updateConfig }: Props = $props();

  /**
   * `def-xxx` 类型的面板，**定义由面板类型决定**，不该再给用户一个能改 def 的下拉。
   *
   * 之前两个下拉都能换定义：面板头部换类型（改 type+config）、
   * 面板内部选定义（只改 config.def）——两者可以不一致，
   * 表现就是"头部说返航行为、里面渲染消息流速率"。
   * 现在内部那个下拉只在通用 `panel` 类型下出现。
   */
  const lockedDef = $derived(panelType.startsWith('def-'));

  /**
   * 当前飞控是不是 PX4。
   *
   * 它决定两件事：
   *   1. 渲染哪一组参数（有 px4Groups 就用 PX4 那份，见下面的 groups）；
   *   2. 没有 px4Groups 的定义仍然显示「这里做不到」的提示 ——
   *      因为这些 JSON 的参数名全是 ArduPilot 的，照常渲染只会得到一排「—」。
   */
  let px4 = $state(isPx4Now());

  /** 取第一个参数名做例子，说清「这个面板依赖的是哪一类参数」 */
  function firstParamName(d: PanelDef): string {
    const g = d.groups[0];
    if (g === undefined) return '—';
    const items = g.items;
    if (items === undefined || items.length === 0) return '—';
    return items[0]?.param ?? '—';
  }

  /**
   * 当前显示哪个定义。**必须是 `$derived`，不能是 `$state`**。
   *
   * 原来写的是 `untrack(() => 从 config.def 读)` + `$state` —— 只在组件**首次创建**时读一次。
   * 而所有 `def-*` 面板共用同一个 `PanelEditor` 组件：从「电机测试」切到「电池监控」时，
   * Svelte **复用了组件实例**，`config.def` 变了但内部 `defId` 没变，
   * 表现就是**下拉的 value 变了、面板内容不变**（用户看到的"切换失败"）。
   *
   * 改成 `$derived` 后，`config.def` 是唯一真相；`pickDef` 只写回 config，不再改内部状态。
   */
  const defId = $derived(
    typeof config.def === 'string' && DEF_BY_ID.has(config.def) ? config.def : (ALL_DEFS[0]?.id ?? '')
  );
  const installing = $derived(defId === 'orientation');
  let mounts = $state.raw<Mount[]>([]);
  let mountVersion = '';
  const def = $derived<PanelDef | null>(
    installing
      ? {
          id: 'orientation',
          title: t('full.full-big-c.editor.orientation.title'),
          groups: px4 ? [] : mounts,
          px4Groups: px4 ? mounts : [],
          danger: t('full.full-big-c.editor.orientation.danger')
        }
      : (DEF_BY_ID.get(defId) ?? ALL_DEFS[0] ?? null)
  );

  // 这几个必须在选组的 derived 之前声明：`groups` 要看 values 决定渲染哪一套。
  // 声明在后会撞上 TDZ（$derived 初始化时就会求值一次）。
  let values = $state<Record<string, number | null>>({});
  let metas = $state<Record<string, ReturnType<typeof getParamMeta>>>({});
  let writeStates = $state<Record<string, WriteState | undefined>>({});

  /**
   * 这份定义的全部候选组（不含 px4Groups，那套按飞控类型单独选）。
   *
   * 为什么要「全部」：`altGroups` 是**同一个固件换了参数名**时的替代版
   * （典型例子：ArduPilot 4.7 把 `SR0_/SR1_` 改名成 `MAV1_/MAV2_`）。
   * 到底该显示哪一套，只有拿到飞控上报的值才知道 —— 所以先把所有候选都取一遍值，
   * 再由 `groups` 决定渲染哪一套。反过来（先定组、再取值）会形成循环依赖。
   */
  function allCandidateGroups(d: PanelDef): GroupDef[] {
    return [...(d.groups ?? []), ...(d.altGroups ?? []), ...(d.px4Groups ?? [])];
  }

  /** 一组参数里有没有**任何**一个收到了值（0 也算有值） */
  function anyValue(gs: GroupDef[]): boolean {
    for (const g of gs) {
      for (const it of groupItems(g)) {
        const v = values[it.param];
        if (v !== null && v !== undefined) return true;
      }
    }
    return false;
  }

  /**
   * 当前该渲染哪一组参数。
   *
   * 优先级：
   *   1. **PX4 且有 px4Groups** → 用 PX4 那套（两边的参数名体系完全不同）
   *   2. 主 groups 里**一个值都读不到**、而 altGroups 有值 → 用 altGroups
   *      （固件换了参数名的情形：ArduPilot 4.7 的 `SRx_*` → `MAVn_*`）
   *   3. 否则用主 groups
   *
   * 第 2 条只在「参数已经拉过一轮」时生效：拉取途中的空值不能当成「这套不存在」。
   */
  const groups = $derived.by(() => {
    const d = def;
    if (d === null) return [];
    if (px4 && d.px4Groups !== undefined) return d.px4Groups;
    const main = d.groups ?? [];
    const alt = d.altGroups;
    // 不看 `paramsState.stage`：它不是响应式的，用它当门禁反而拿不到最新值。
    // 「alt 有值而主组没值」本身就是直接证据 —— 空值只会在参数还没到的时候出现，
    // 而那时 alt 也不可能已经有值。
    if (alt !== undefined && alt.length > 0 && anyValue(alt) && !anyValue(main)) return alt;
    if (d.id === 'rtl' || d.id === 'land') {
      return main.map((g) => ({
        ...g,
        items: groupItems(g).map((it) => (it.metric && values[it.metric.param] != null ? it.metric : it))
      }));
    }
    return main;
  });

  /** 面板说明原文：PX4 且有 px4Note 时用它替代 note（两边的差异只有这里讲得清） */
  const noteRaw = $derived(px4 ? (def?.px4Note ?? def?.note) : def?.note);
  /** 显示用说明：原文按当前 locale 查映射，切换语言时响应式更新 */
  const noteText = $derived(noteRaw === undefined ? undefined : defText(noteRaw, currentLocale()));

  /**
   * 这份定义里**当前显示的那一组**参数，在当前固件上一个都读不到。
   *
   * 判据必须与 [`groups`] 用**同一组**参数：早先这里只认 `d.groups`，而 `groups`
   * 会按实际取到的值改用 `altGroups`（ArduPilot 4.7 的 `SRx_*` → `MAVn_*`）。
   * 两者不一致时，ArduPilot 4.7 上表单正常显示 MAVn_* 的同时，顶部却报
   * 「固件里没有这些参数」——说的是另一套参数名，用户无从查证。
   *
   * 判定要卡在「已经收到过参数」上，否则拉取途中每一行都是 null，
   * 会误报成「固件没有这些参数」。
   */
  const paramsGone = $derived.by(() => {
    const d = def;
    if (d === null) return false;
    // 判据用「已经收到过参数」而不是「stage === 'done'」：
    // paramsState 是**普通对象**（不是 $state），它的 stage 在 derived 里读到的
    // 只是某一刻的快照，靠它当门禁会得到莫名其妙的 false。
    // 收到过参数（received > 0）就足以说明链路和参数通道都在工作。
    if (paramsState.received === 0) return false;
    const items = groups
      .flatMap((g: GroupDef) => groupItems(g))
      .filter(
        (it: ItemDef) => it.type === 'number' || it.type === 'bool' || it.type === 'enum' || it.type === 'bitmask'
      );
    if (items.length === 0) return false;
    return items.every((it: ItemDef) => values[it.param] === null || values[it.param] === undefined);
  });

  /** number 输入框的草稿（param → 文本）；有草稿时显示草稿，否则显示服务器的值 */
  let draft = $state<Record<string, string>>({});
  /** 就地校验错误（param → key/参数） */
  let invalid = $state<Record<string, UiMsg | undefined>>({});
  /** bitmask 的勾选状态（param → 合成后的整数） */
  let bitDraft = $state<Record<string, number>>({});
  // ---- §3.1 action 的状态 ----
  /** param → { param1: 1, param2: 0, ... } */
  let actionInputs = $state<Record<string, Record<string, number>>>({});
  /** 待确认的动作（非 null 时弹二次确认） */
  let confirmAction = $state<ItemDef | null>(null);
  let actionNote = $state<UiMsg | null>(null);
  let cmdTick = $state(0);
  /** commandState.available 的响应式镜像（普通对象的属性改动 Svelte 不会追踪） */
  let cmdAvailable = $state(false);

  function inputVal(it: ItemDef, inp: ActionInputDef): number {
    const bag = actionInputs[it.param];
    const v = bag?.[inp.key];
    if (typeof v === 'number' && Number.isFinite(v)) return v;
    return inp.default ?? 0;
  }

  function setInputVal(it: ItemDef, inp: ActionInputDef, raw: string): void {
    const v = Number(raw);
    if (!Number.isFinite(v)) return;
    const bag = { ...(actionInputs[it.param] ?? {}) };
    bag[inp.key] = v;
    actionInputs = { ...actionInputs, [it.param]: bag };
  }

  /** 点按钮：先校验 inputs，再弹确认原文（不允许省略） */
  function askAction(it: ItemDef): void {
    actionNote = null;
    for (const inp of it.inputs ?? []) {
      if (inp.type !== 'number') continue;
      const v = inputVal(it, inp);
      if (inp.min !== undefined && v < inp.min) {
        actionNote = {
          key: 'full.full-big-c.editor.err.actionBelowMin',
          params: { label: defText(inp.label, currentLocale()), min: inp.min }
        };
        return;
      }
      if (inp.max !== undefined && v > inp.max) {
        actionNote = {
          key: 'full.full-big-c.editor.err.actionAboveMax',
          params: { label: defText(inp.label, currentLocale()), max: inp.max }
        };
        return;
      }
    }
    confirmAction = it;
  }

  function runAction(): void {
    const it = confirmAction;
    confirmAction = null;
    if (it === null || it.command === undefined) return;
    const params: Record<string, number> = {};
    for (const inp of it.inputs ?? []) params[inp.key] = inputVal(it, inp);
    sendCommand(
      it.command,
      params,
      it.label === undefined ? t('full.full-big-c.editor.action.defaultLabel') : defText(it.label, currentLocale())
    );
    actionNote = null;
  }

  /** 在途/最近一次命令的显示文本 */
  function resultName(result: number): string {
    switch (result) {
      case 0:
        return t('full.full-big-c.editor.cmdResult.accepted');
      case 1:
        return t('full.full-big-c.editor.cmdResult.temporarilyRejected');
      case 2:
        return t('full.full-big-c.editor.cmdResult.rejected');
      case 3:
        return t('full.full-big-c.editor.cmdResult.unsupported');
      case 4:
        return t('full.full-big-c.editor.cmdResult.failed');
      case 5:
        return t('full.full-big-c.editor.cmdResult.inProgress');
      case 6:
        return t('full.full-big-c.editor.cmdResult.cancelled');
      default:
        return 'result=' + result;
    }
  }

  function cmdStatus(): { text: string; cls: string } {
    const run = commandState.inFlight ?? commandState.last;
    if (run === null) return { text: '', cls: '' };
    const inFlight = commandState.inFlight !== null;
    if (run.result === 5) return { text: t('full.full-big-c.editor.cmd.inProgress'), cls: 'sending' };
    if (inFlight) return { text: t('full.full-big-c.editor.cmd.sent'), cls: 'sending' };
    if (run.error !== '') return { text: run.error + ' · ' + run.elapsedMs + ' ms', cls: 'failed' };
    return { text: resultName(run.result) + ' · ' + run.elapsedMs + ' ms', cls: 'done' };
  }

  /** 当前值/状态的镜像（200 ms 刷新一次） */

  /**
   * 把一组展开成 item 列表。
   * generator（多实例）在这里生成**参数名**——命名规则来自 ArduPilot 本身：
   * 实例 1 没有数字（COMPASS_OFS_X），实例 n 把 n 插在后缀前面（COMPASS_OFS2_X）。
   * 注意只生成名字，不猜分组（§4）。生成的项按 number 处理，范围/步进仍取自 pdef。
   */
  function groupItems(g: GroupDef): ItemDef[] {
    if (g.items !== undefined) return g.items;
    const gen = g.generator;
    if (gen === undefined || gen.kind !== 'multi_instance') return [];
    const out: ItemDef[] = [];
    for (const inst of gen.instances) {
      const mid = inst === 1 ? '' : String(inst);
      for (const suffix of gen.suffixes) {
        // ArduPilot 的多实例命名不是把数字放在前缀后，而是**插在后缀的最后一个下划线之前**：
        //   OFS_X + 2 → OFS2_X  → COMPASS_OFS2_X   （不是 COMPASS2_OFS_X）
        //   USE   + 2 → USE2    → COMPASS_USE2
        // 一开始我按"前缀+数字"生成，生成了 COMPASS2_OFS_X —— 用 pdef 对照立刻能发现它不存在。
        const parts = suffix.split('_');
        const cut = Math.max(0, parts.length - 1);
        const head = parts.slice(0, cut).join('_');
        const tail = parts.slice(cut).join('_');
        const body = head === '' ? tail + mid : head + mid + '_' + tail;
        out.push({ param: gen.prefix + '_' + body, type: 'number' });
      }
    }
    return out;
  }

  type Change = { it: ItemDef; before: number; value: number; force: boolean };
  let staged = $state<Record<string, Change>>({});
  const entries = $derived(Object.values(staged));
  let queue = $state<string[]>([]);
  let result = $state<UiMsg | null>(null);
  let session = parameterSession;
  let firmware = isPx4Now();

  function undo(name: string): void {
    if (installing && /^CAL_MAG\d+_ROT$/.test(name) && values[name] !== 100) {
      for (const suffix of ['ROLL', 'PITCH', 'YAW']) undo(name.replace(/ROT$/, suffix));
    }
    delete staged[name];
    delete draft[name];
    delete bitDraft[name];
    delete maskText[name];
    delete invalid[name];
  }

  function discard(): void {
    staged = {};
    draft = {};
    bitDraft = {};
    maskText = {};
    invalid = {};
    queue = [];
    result = null;
  }

  function stage(it: ItemDef, value: number, force = false): void {
    const name = it.param;
    const before = staged[name]?.before ?? values[name];
    if (queue.length || before == null || !Number.isFinite(value)) return;
    result = null;
    if (value === before) return undo(name);
    staged[name] = { it, before, value, force };
  }

  function stop(text: UiMsg | null): void {
    queue = [];
    result = text;
  }

  function mountBlock(): string {
    return (
      calibrationBlock(currentLocale()) ||
      (readAutopilot() !== (px4 ? 12 : 3) ? t('full.full-big-c.editor.err.firmwareMismatch') : '')
    );
  }

  function editMount(it: MountField, text: string): void {
    if (queue.length) return;
    const name = it.param;
    const before = staged[name]?.before ?? values[name];
    if (before == null || before !== getParamValue(name)) {
      invalid[name] = { key: 'full.full-big-c.editor.err.originalChanged' };
      return;
    }
    if (name.startsWith('CAL_MAG') && it.axis === 'rotation' && Number(text) !== 100) {
      for (const suffix of ['ROLL', 'PITCH', 'YAW']) undo(name.replace(/ROT$/, suffix));
    }
    const check = validateNumber(it, text);
    draft[name] = text;
    invalid[name] = check.msg ?? undefined;
    if (!check.ok || (it.unit === 'cdeg' && !Number.isInteger(check.value))) {
      if (invalid[name] === undefined) invalid[name] = { key: 'full.full-big-c.editor.err.integer' };
      return;
    }
    if (check.value === before) delete staged[name];
    else stage(it, check.value);
  }

  function sendNext(): void {
    const name = queue[0];
    if (!name) return stop({ key: 'full.full-big-c.editor.result.batchDone' });
    const change = staged[name];
    if (
      !change ||
      !commandState.available ||
      session !== parameterSession ||
      firmware !== isPx4Now() ||
      getParamValue(name) !== change.before ||
      isWriteBusy()
    ) {
      return stop({ key: 'full.full-big-c.editor.result.stoppedChanged', params: { name } });
    }
    const { it, value, force } = change;
    if (installing) {
      const rotation = name.match(/^(CAL_(?:ACC|MAG|GYRO)\d+)_/)?.[1];
      if (
        (/^CAL_MAG\d+_(ROLL|PITCH|YAW)$/.test(name) && getParamValue(rotation + '_ROT') !== 100) ||
        mountBlock() ||
        (rotation && getParamValue(rotation + '_ROT') === -1) ||
        (it.type === 'enum' && !(it.values ?? getParamMeta(name)?.values)?.some((o) => o.value === value))
      )
        return stop({ key: 'full.full-big-c.editor.result.mountChanged', params: { name } });
    }
    const deps = [it.cond, ...(it.requires ?? []), ...(it.conflicts ?? [])];
    for (const dep of deps) if (dep) values[dep.param] = getParamValue(dep.param);
    metas[name] = getParamMeta(name);
    if (
      disabled(it) ||
      !guard(it) ||
      (!force && it.type === 'number' && !validateNumber(it, String(value)).ok) ||
      !submitWrite(name, value)
    )
      return stop({ key: 'full.full-big-c.editor.result.rejected', params: { name } });
    result = {
      key: 'full.full-big-c.editor.result.waiting',
      params: { name, remaining: queue.length }
    };
  }

  function review(): void {
    if (installing && Object.values(invalid).some(Boolean))
      return stop({ key: 'full.full-big-c.editor.result.fixInvalidMount' });
    if (!entries.length || queue.length) return;
    const lines = entries.map(
      ({ it, before, value, force }) =>
        it.param +
        '   ' +
        shortestF32(before) +
        ' → ' +
        value +
        ' ' +
        (it.unit ?? metas[it.param]?.units ?? '') +
        (force ? t('full.full-big-c.editor.forceTag') : '')
    );
    if (installing && mountBlock()) {
      window.alert(t('full.full-big-c.editor.result.mountPreview', { block: mountBlock(), lines: lines.join('\n') }));
      return;
    }
    if (!window.confirm(t('full.full-big-c.editor.result.confirmWrite', { lines: lines.join('\n') }))) return;
    queue = Object.keys(staged);
    sendNext();
  }

  // 每 200 ms 把"服务器的值 + 写入状态"镜像到响应式状态。
  // 低频（面板是参数编辑，不是高频遥测），不会踩 PITFALLS F2。
  onMount(() => {
    // DSL 面板也是参数数据的消费者：单独打开（布局里没有 Params 面板）时
    // 必须自己触发一次拉取，否则所有值都是空、cond 全部判 false。
    const release = acquireParams();
    const unsubscribe = onWriteSettled((name, ok, error) => {
      if (queue[0] !== name) return;
      const actual = writeStateOf(name)?.value;
      if (!ok || actual == null || Math.fround(actual) !== Math.fround(staged[name]!.value))
        return stop(
          error
            ? { key: 'full.full-big-c.editor.result.writeError', params: { name, error } }
            : { key: 'full.full-big-c.editor.result.readbackMismatch', params: { name } }
        );
      values[name] = actual;
      undo(name);
      queue.shift();
      sendNext();
    });
    const refresh = () => {
      px4 = isPx4Now();
      if (session !== parameterSession || firmware !== isPx4Now()) {
        discard();
        session = parameterSession;
        firmware = isPx4Now();
      }
      if (installing) {
        const version = [
          parameterSession,
          px4,
          paramsState.received,
          paramsState.valuesChunks,
          paramsState.lastMetaAt
        ].join(':');
        if (version !== mountVersion) {
          mounts = sensorMounts(reportedParameterNames(), px4, getParamMeta);
          mountVersion = version;
        }
      }
      const d = def;
      if (d === null) return;
      // 值必须**把全部候选组都取一遍**：主 groups、PX4 版、以及版本替代版（altGroups）。
      // 只取当前要显示的那一套会形成「选哪套 → 依赖 values → 又决定选哪套」的循环，
      // 循环里的 derived 永远停在初始答案上（踩过一次）。
      const gs = allCandidateGroups(d);
      const nextValues: Record<string, number | null> = {};
      const nextMetas: Record<string, ReturnType<typeof getParamMeta>> = {};
      const nextWrites: Record<string, WriteState | undefined> = {};
      for (const g of gs) {
        for (const row of groupItems(g)) {
          for (const it of row.metric ? [row, row.metric] : [row]) {
            nextValues[it.param] = getParamValue(it.param);
            nextMetas[it.param] = getParamMeta(it.param);
            nextWrites[it.param] = writeStateOf(it.param);
          }
        }
      }
      values = nextValues;
      metas = nextMetas;
      writeStates = nextWrites;
      // commandState 是普通对象，靠这两个镜像/tick 触发重渲染
      cmdTick = (cmdTick + 1) % 100000;
      cmdAvailable = commandState.available;
    };
    refresh();
    const timer = window.setInterval(refresh, 200);
    return () => {
      window.clearInterval(timer);
      unsubscribe();
      release();
    };
  });

  function pickDef(id: string): void {
    // **只写回 config**，不再改内部状态 —— defId 是 $derived，跟着 config 走。
    // 同时清掉草稿类状态，避免上一个定义的编辑残留带过来。
    discard();
    updateConfig?.({ def: id });
  }

  // ---- requires / conflicts（写入前校验）----
  /**
   * 检查一条 ItemDef 的前置条件是否满足。
   * 返回 null = 可以写；返回字符串 = 拒绝原因（原文）。
   *
   * 与 condOk 的区别：condOk 只影响"能不能编辑"，这里影响"能不能写下去"。
   * 一个参数可能 cond 成立（可编辑）但 requires 不成立（写了也没用/会造成矛盾）。
   */
  function requireFailure(it: ItemDef): UiMsg | null {
    for (const r of it.requires ?? []) {
      const v = values[r.param];
      if (v === undefined) return { key: 'full.full-big-c.editor.err.missingRequire', params: { param: r.param } };
      if (!condOk(r as CondDef)) return { raw: r.reason };
    }
    for (const r of it.conflicts ?? []) {
      const v = values[r.param];
      if (v === undefined) continue;
      if (condOk(r as CondDef)) return { raw: r.reason };
    }
    return null;
  }

  // ---- cond（§5，只有五个操作符）----
  function condOk(cond: CondDef | undefined): boolean {
    if (cond === undefined) return true;
    const v = values[cond.param];
    if (v === null || v === undefined) return false; // 监听目标未知时保守禁用
    if (cond.eq !== undefined) return v === Number(cond.eq);
    if (cond.neq !== undefined) return v !== Number(cond.neq);
    if (cond.in !== undefined) return cond.in.some((x) => v === Number(x));
    if (cond.bit !== undefined) {
      const want = cond.bitIs ?? 1;
      const got = ((Math.trunc(v) >> cond.bit) & 1) === 1 ? 1 : 0;
      return got === want;
    }
    if (cond.gt !== undefined) return v > cond.gt;
    if (cond.lt !== undefined) return v < cond.lt;
    return true;
  }

  function disabled(it: ItemDef): boolean {
    // 飞控上没有这个参数时不给控件：能点能填但写不进去，比灰掉更让人困惑
    return !condOk(it.cond) || missingParam(it);
  }

  // ---- 校验（前端双重校验的另一半；服务端还会再校验一次）----
  /**
   * pdef（或定义里写死的 min/max）给出的量程。
   *
   * 面板上**必须把它显示出来**：滑块和输入框不给范围，用户只能靠猜 ——
   * 改 PID 时把 P 从 0.135 拖到 3 才失败，比一开始就看到「范围 0–2」糟得多。
   */
  function rangeOf(it: ItemDef): [number, number] | null {
    const meta = metas[it.param];
    const lo = it.min ?? meta?.range?.[0];
    const hi = it.max ?? meta?.range?.[1];
    return lo !== undefined && hi !== undefined ? [lo, hi] : null;
  }

  /** 当前草稿值是否越界（只影响提示，不影响能不能写） */
  function outOfRange(it: ItemDef): boolean {
    const t = draft[it.param];
    if (t === undefined) return false;
    const v = Number(t.trim());
    const rg = rangeOf(it);
    if (!Number.isFinite(v) || rg === null) return false;
    return v < rg[0] || v > rg[1];
  }

  /** 草稿是个合法数字（越界也算）→ 可以走「强制暂存」 */
  function canForce(it: ItemDef): boolean {
    const t = draft[it.param];
    if (t === undefined) return false;
    return Number.isFinite(Number(t.trim()));
  }

  function validateNumber(
    it: ItemDef,
    text: string
  ): { ok: boolean; msg: UiMsg | null; value: number; outOfRange: boolean } {
    const s = text.trim();
    if (s === '')
      return { ok: false, msg: { key: 'full.full-big-c.editor.err.empty' }, value: Number.NaN, outOfRange: false };
    const v = Number(s);
    if (!Number.isFinite(v))
      return { ok: false, msg: { key: 'full.full-big-c.editor.err.notNumber' }, value: Number.NaN, outOfRange: false };
    const meta = metas[it.param];
    const lo = it.min ?? meta?.range?.[0];
    const hi = it.max ?? meta?.range?.[1];
    // 越界与「不是数字」必须分开：前者可以**强制暂存**（飞控自己会夹紧或拒绝），
    // 后者是纯粹的输入错误。混成一个 bool 就没法给「强制暂存」这个出口。
    if (lo !== undefined && v < lo)
      return {
        ok: false,
        msg: { key: 'full.full-big-c.editor.err.belowMin', params: { lo } },
        value: v,
        outOfRange: true
      };
    if (hi !== undefined && v > hi)
      return {
        ok: false,
        msg: { key: 'full.full-big-c.editor.err.aboveMax', params: { hi } },
        value: v,
        outOfRange: true
      };
    return { ok: true, msg: null, value: v, outOfRange: false };
  }

  function onNumberInput(it: ItemDef, text: string): void {
    delete staged[it.param];
    delete invalid[it.param];
    result = null;

    draft = { ...draft, [it.param]: text };
    const r = validateNumber(it, text);
    invalid = { ...invalid, [it.param]: r.ok ? undefined : (r.msg ?? undefined) };
    if (r.ok) clearWriteState(it.param);
  }

  /**
   * 写入前的统一守卫。返回 true = 放行。
   * 拒绝时把原因写进 invalid[param]，UI 上会显示在那一行下面。
   */
  function guard(it: ItemDef): boolean {
    const why = requireFailure(it);
    if (why !== null) {
      invalid = { ...invalid, [it.param]: why };
      return false;
    }
    return true;
  }

  /**
   * @param force true = **强制暂存**：跳过范围检查，把值原样发给飞控。
   *
   * 为什么要有这个出口：pdef 里的 Range 是固件的「标称范围」，不是硬约束 ——
   * ArduPilot 对多数参数只做 `constrain`，也有参数会接受超范围值（例如把某增益
   * 调到 0 以外做实验、或某些自定义固件放宽了范围）。一刀切禁止写入，等于把
   * 「固件允许但文档没写」的那部分操作从地面站里抹掉了。
   * 但**默认路径仍然拦**：越界是明确的异常，要用户自己再点一次。
   */
  function applyNumber(it: ItemDef, force = false): void {
    const text = draft[it.param];
    if (text === undefined) return;
    const r = validateNumber(it, text);
    if (!r.ok && !force) {
      invalid = { ...invalid, [it.param]: r.msg ?? undefined };
      return; // 就地报错，**不发请求**
    }
    if (!r.ok && force && !Number.isFinite(r.value)) {
      invalid = { ...invalid, [it.param]: { key: 'full.full-big-c.editor.err.notNumberForce' } };
      return;
    }
    invalid = { ...invalid, [it.param]: undefined };
    if (!guard(it)) return;
    stage(it, r.value, force);
  }

  function applyEnum(it: ItemDef, raw: string): void {
    const v = Number(raw);
    if (!Number.isFinite(v)) return;
    if (!guard(it)) return;
    clearWriteState(it.param);
    stage(it, v);
  }

  function applyBool(it: ItemDef, on: boolean): void {
    if (!guard(it)) return;
    clearWriteState(it.param);
    stage(it, on ? 1 : 0);
  }

  /**
   * 位掩码的**十进制快捷输入**草稿（param → 用户敲的文本）。
   *
   * 为什么需要：`EK3_IMU_MASK` 这种参数现场常见的写法是「31 = 全开」「3 = 前两个」，
   * 让人一个个点复选框既慢又容易点错；而 pdef 里的说明、别人的配置文件、
   * 网上抄来的调参建议，**给的都是十进制数**。
   */
  let maskText = $state<Record<string, string>>({});

  function onMaskInput(it: ItemDef, text: string): void {
    delete staged[it.param];
    delete invalid[it.param];
    result = null;

    maskText = { ...maskText, [it.param]: text };
    const t = text.trim();
    if (t === '') {
      invalid = { ...invalid, [it.param]: undefined };
      return;
    }
    const v = Number(t);
    // MAVLink 的位掩码参数是 32 位：0..2^32-1。负数/小数/超大值一律就地拒绝。
    if (!Number.isInteger(v) || v < 0 || v > 4294967295) {
      invalid = { ...invalid, [it.param]: { key: 'full.full-big-c.editor.err.bitmaskRange' } };
      return;
    }
    invalid = { ...invalid, [it.param]: undefined };
    // 输入的同时就把复选框点亮：用户是在**看**这一组位，不是盲敲一个数
    bitDraft = { ...bitDraft, [it.param]: v >>> 0 };
  }

  function toggleBit(it: ItemDef, bit: number): void {
    delete staged[it.param];
    delete invalid[it.param];
    result = null;

    const current = bitDraft[it.param] ?? values[it.param] ?? 0;
    const next = (current ^ (1 << bit)) >>> 0;
    bitDraft = { ...bitDraft, [it.param]: next };
    // 手点之后让输入框跟随合成值：留着旧草稿会显示一个和复选框不一致的数
    const m = { ...maskText };
    delete m[it.param];
    maskText = m;
  }

  function applyBits(it: ItemDef): void {
    if (invalid[it.param] || maskText[it.param]?.trim() === '') return;
    const v = bitDraft[it.param] ?? values[it.param] ?? 0;
    if (!guard(it)) return;
    clearWriteState(it.param);
    stage(it, v);
  }

  /**
   * 位标签的来源：面板定义优先，pdef 兜底。
   * 返回的第二个值表示来源，UI 上要标出来——否则以后没人知道哪个是对的。
   */
  function bitLabels(it: ItemDef): { bits: { bit: number; text: string; text_en?: string }[]; fromDef: boolean } {
    if (it.bits !== undefined && it.bits.length > 0) return { bits: it.bits, fromDef: true };
    return { bits: metas[it.param]?.bitmask ?? [], fromDef: false };
  }

  /**
   * 枚举 / 位标签的显示文本：定义里的中文走 defs 映射，参数元数据（pdef）走原有 enumText 的 text_en。
   * 两者都随 currentLocale() 响应。
   */
  function enumOptText(o: { text: string; text_en?: string }): string {
    return enumText({ text: defText(o.text, currentLocale()), text_en: o.text_en });
  }

  /**
   * 「没有元数据」有三种完全不同的原因，界面上必须分开说 ——
   * 否则用户/维护者只能猜，而这条提示已经误导过三次：
   *   1. 面板读错了定义     （现在有自检，不会再出现）
   *   2. pdef 里没有整段参数（换元数据源后已解决）
   *   3. 元数据有但解析失败  （Values 格式那次）
   *
   * 剩下三种真实情况：
   *   loading   —— 参数还在拉，稍等就有
   *   absent    —— 拉完了，元数据里没有、飞控也没有：这个固件不认这个名字
   *   gone      —— **元数据里有、这台飞控没有**：元数据表是「该固件所有机型/板子
   *                可能有的参数」的全集，真机只编译进自己那一份（PX4 1.18：元数据
   *                3092 条，COM14 上真机报 1199 条）。按名字查得到说明不等于飞控
   *                有这个参数，能不能写要看**有没有值**。
   *   bare      —— 有值但 pdef 没写文档（裸参数，少见）
   */
  type MetaState = 'ok' | 'nofc' | 'loading' | 'absent' | 'gone' | 'bare';

  function metaState(it: ItemDef): MetaState {
    // **idle 不等于"加载中"**：没有飞控时 stage 一直是 idle，
    // 这时候说"加载中"会让人以为在等，其实永远等不到。
    if (paramsState.stage === 'idle') return 'nofc';
    // **判存在性用值，不用元数据**（第 30 轮踩过：PX4 面板满屏「该参数没有枚举定义」，
    // 根因就是这里先看 metas —— 元数据里有这个参数，飞控上却没有，于是状态被报成 ok，
    // 后面所有"这个固件没有"的分支都不会走到）。
    // **必须用 == null**：getParamValue 没有值时返回 null（不是 undefined）。
    const hasValue = values[it.param] != null;
    // **必须用 != null**：getParamMeta 没有元数据时返回 null（不是 undefined），
    // 只判 undefined 会把 null 当成"有元数据"。
    const hasMeta = metas[it.param] != null;
    if (!hasValue) {
      if (paramsState.stage !== 'done') return 'loading';
      return hasMeta ? 'gone' : 'absent';
    }
    return hasMeta ? 'ok' : 'bare';
  }

  /**
   * 这一项在当前飞控上**存不存在**。
   *
   * 不存在时不给输入框（写过去只会收到一个失败，或者更糟：写进同名的新参数），
   * 只在行内说明。三种状态共用这一个判据，避免各分支各写一套。
   */
  function missingParam(it: ItemDef): boolean {
    const s = metaState(it);
    return s === 'gone' || s === 'absent';
  }

  function metaHint(it: ItemDef): string {
    switch (metaState(it)) {
      case 'nofc':
        return t('full.full-big-c.editor.meta.nofc');
      case 'loading':
        return t('full.full-big-c.editor.meta.loading');
      case 'gone':
        return t('full.full-big-c.editor.meta.gone');
      case 'absent':
        return t('full.full-big-c.editor.meta.absent');
      case 'bare':
        //
        // 「裸参数」只该在**我们以为有元数据但其实没有**的时候出现。
        // PX4 下这是常态（没有 pdef），但那不是缺陷——
        // 面板定义里的 `help` 就是给这种情况写的中文说明。
        // 一直显示「有值但无文档」等于把「我们自己没有那份文档」
        // 说成「这个参数没文档」，对用户没有帮助。
        if (px4 && it.help !== undefined && it.help !== '') return '';
        return t('full.full-big-c.editor.meta.bare');
      default:
        return '';
    }
  }

  /**
   * 有元数据但**一个值都没读到**。
   *
   * 这跟「无元数据」是两种完全不同的情况：
   *   无元数据 -> 连输入框该长什么样都不知道
   *   有元数据无值 -> 界面完整，但每个数字都是 `—`（或滑块在默认位置）
   * 后者更容易误导：用户看到控件会以为那是飞控里的当前值。
   */
  function valueMissing(): boolean {
    let total = 0;
    let withValue = 0;
    for (const g of groups) {
      for (const it of g.items ?? []) {
        if (!PARAM_TYPES.has(it.type)) continue;
        if (metas[it.param] == null) continue;
        // 这台飞控根本没有的参数不算「没读到值」：那是两件事，
        // 混在一起会让用户在只连了 PX4 的面板上看到「检查链路是否连通」。
        if (missingParam(it)) continue;
        total++;
        // **必须用 != null**：refresh() 里写的是 `nextValues[p] = getParamValue(p)`，
        // 没有值时那个值是 **null 不是 undefined**。只判 undefined 会把 null 当成"有值"，
        // 于是 withValue 永远 > 0，这条提示永远不显示。
        //
        // 同一个坑的第三次：getParamMeta 也是返回 null（第 29 轮踩过）。
        // 这两个 API 的约定应该统一，但在那之前只能每次都记得用 != null。
        if (values[it.param] != null) withValue++;
      }
    }
    return total > 0 && withValue === 0;
  }

  /**
   * 值的显示文本。**一律用 f32 最短往返表示**，与参数面板、编辑框同一口径。
   *
   * 原来按 `increment`/`step` 做 toFixed：ATC_RAT_PIT_D 真实值 0.0036、increment=0.001
   * → 显示 0.004，而点开编辑框是 0.0036。同一行两个数，用户不知道该信哪个。
   * increment 表达的是「有效精度」，不是「要四舍五入到几位」。
   *
   * `decimals` 是定义里显式要求的小数位（量测读数类），仍然尊重。
   */
  function displayValue(it: ItemDef): string {
    const v = values[it.param];
    if (v === null || v === undefined) return '—';
    const meta = metas[it.param];
    if (meta?.values !== undefined) {
      for (const o of meta.values)
        if (Math.abs(o.value - v) < 1e-9) return enumOptText(o) + ' (' + shortestF32(v) + ')';
    }
    if (it.decimals !== undefined) return v.toFixed(it.decimals);
    return shortestF32(v);
  }

  function statusText(it: ItemDef): { text: string; cls: string } {
    const w = writeStates[it.param];
    if (w === undefined || w.phase === 'idle') return { text: '', cls: '' };
    if (w.phase === 'sending') return { text: t('full.full-big-c.editor.status.sending'), cls: 'sending' };
    if (w.phase === 'done') {
      const text =
        w.value !== null
          ? t('full.full-big-c.editor.status.doneValue', { ms: w.elapsedMs, value: w.value })
          : t('full.full-big-c.editor.status.done', { ms: w.elapsedMs });
      return { text, cls: 'done' };
    }
    return { text: t('full.full-big-c.editor.status.failed', { error: w.error }), cls: 'failed' };
  }
</script>

{#if def === null}
  <div class="empty">{t('full.full-big-c.editor.empty')}</div>
{:else if px4 && def.px4Groups === undefined}
  <!--
      **仍走守卫的，只有「没有 px4Groups 的定义」。**

      groups 里是另一套飞控的参数名，在这台飞控上一个都不存在，照常渲染会得到
      **一排「—」和写不进去的输入框**——比空白更糟，会让人以为飞控坏了。

      所以做法是：能查清对应关系的面板在 JSON 里补一份 px4Groups（参数名必须存在于
      data/px4-params-1.18.txt，由 scripts/check-px4-params.mjs 校验），
      查不清的继续在这里拦。**编一份不存在的对应关系比说「这里做不到」更危险。**
  -->
  <ArduPilotOnly
    what={t('full.full-big-c.editor.ardupilotOnly.what', { param: firstParamName(def) })}
    alt={t('full.full-big-c.editor.ardupilotOnly.alt')}
  />
{:else}
  <div class="editor">
    <div class="tools">
      {#if installing}
        <span class="deflock">{t('full.full-big-c.editor.installTitle')}</span>
      {:else if lockedDef}
        <!-- def-xxx 类型的定义由面板类型决定，这里只显示名字不给改；
             要换定义请用面板头部的「换面板类型」下拉。 -->
        <span class="deflock">{defText(px4 ? (def.px4Title ?? def.title) : def.title, currentLocale())}</span>
      {:else}
        <select
          class="defsel"
          disabled={!!queue.length}
          onchange={(e) => pickDef((e.currentTarget as HTMLSelectElement).value)}
        >
          {#each SELECTABLE_DEFS as d (d.id)}
            <option value={d.id} selected={d.id === defId}>{defText(d.title, currentLocale())}</option>
          {/each}
        </select>
      {/if}
      <!-- 适用范围标签：按当前固件说，别把 ArduPilot 的名字挂在 PX4 上 -->
      {#if !installing}<span
          class="tag"
          title={def.vehicle === undefined ? undefined : defText(def.vehicle, currentLocale())}
        >
          {def.px4Groups !== undefined ? (px4 ? 'PX4' : 'ArduPilot') : t('full.full-big-c.editor.onlyArduPilot')}
        </span>{/if}
      <span class="grow"></span>
      {#if result}<span role="status">{msgText(result)}</span>{/if}
      {#if queue.length}
        <button class="apply" onclick={() => stop({ key: 'full.full-big-c.editor.result.stopPending' })}>
          {t('full.full-big-c.editor.btn.stop')}
        </button>
      {:else if entries.length || (installing && Object.values(invalid).some(Boolean))}
        <button class="apply" onclick={discard}>{t('full.full-big-c.editor.btn.discardAll')}</button>
        <button class="apply" disabled={(!installing && !cmdAvailable) || !entries.length} onclick={review}>
          {installing ? t('full.full-big-c.editor.btn.previewEdit') : t('full.full-big-c.editor.btn.previewWrite')} · {entries.length}
        </button>
      {:else}
        <span class="dim">{t('full.full-big-c.editor.toolsHint')}</span>
      {/if}
    </div>

    <!-- §6：每个面板都必须有危险提示 -->
    <div class="danger">⚠ <InlineMd text={defText(def.danger, currentLocale())} /></div>
    {#if !installing && paramsGone}
      <!-- 参数拉取已经完成，这组参数一个都没出现：不是链路问题，是固件里没有它们 -->
      <div class="pnote warn">
        <strong>{t('full.full-big-c.editor.pnote.goneTitle')}</strong>{t('full.full-big-c.editor.pnote.goneHead', {
          received: paramsState.received
        })}<code>SRx_*</code>{t('full.full-big-c.editor.pnote.goneMid')}<code>MAV_CMD_SET_MESSAGE_INTERVAL</code>{t(
          'full.full-big-c.editor.pnote.goneTail'
        )}
      </div>
    {:else if !installing && valueMissing()}
      <div class="pnote warn">
        {t('full.full-big-c.editor.pnote.valueMissing.pre')}<strong>
          {t('full.full-big-c.editor.pnote.valueMissing.strong')}
        </strong>{t('full.full-big-c.editor.pnote.valueMissing.post')}
      </div>
    {/if}
    <!-- PX4 且有 px4Note 时用它替代 note：两边的差异（例如围栏没有总开关）只能这么讲清楚 -->
    {#if noteText !== undefined}
      <Note title={t('full.full-big-c.editor.note.title')} tone="info"><InlineMd text={noteText} /></Note>
    {/if}

    <div class="body" inert={!!queue.length}>
      {#if installing}
        <SensorMounts {mounts} {values} {metas} {draft} {invalid} {staged} edit={editMount} {undo} />
      {:else}
        {#each groups as g (g.title)}
          <section class="group">
            <h3>{defText(g.title, currentLocale())}</h3>
            {#each groupItems(g) as it (it.param)}
              {@const off = disabled(it)}
              {@const st = statusText(it)}
              {@const change = staged[it.param]}
              <div class="item" class:off class:changed={!!change}>
                <div class="left">
                  <span class="pname">{it.param}</span>
                  <span class="human" class:dim={metaState(it) !== 'ok'}>
                    {paramText(
                      metas[it.param],
                      it.label === undefined ? metaHint(it) : defText(it.label, currentLocale())
                    )}
                  </span>
                  {#if it.help}<span class="help">{defText(it.help, currentLocale())}</span>{/if}
                  {#if it.cond && !condOk(it.cond)}<span class="cond">
                      {t('full.full-big-c.editor.cond.unsatisfied', { param: it.cond?.param ?? '' })}
                    </span>{/if}
                </div>

                <div class="ctrl">
                  {#if PARAM_TYPES.has(it.type) && missingParam(it)}
                    <!-- 飞控上没有这个参数时**一律只给一句说明**，不给控件：
                       输入框能填、复选框能点、下拉能选，但写过去只会收到失败，
                       更糟的是看起来像"当前值是 0/关/未设置"。 -->
                    <span class="ro" title={metaHint(it)}>{t('full.full-big-c.editor.missing.ro')}</span>
                  {:else if it.type === 'action'}
                    {@const st = cmdStatus()}
                    <div class="act">
                      {#if it.danger}<div class="actdanger">⚠ {defText(it.danger, currentLocale())}</div>{/if}
                      <div class="actinputs">
                        {#each it.inputs ?? [] as inp (inp.key)}
                          <label class="actinput">
                            <span>{defText(inp.label, currentLocale())}</span>
                            {#if inp.type === 'enum'}
                              <select
                                class="inp"
                                onchange={(e) => setInputVal(it, inp, (e.currentTarget as HTMLSelectElement).value)}
                              >
                                {#each inp.values ?? [] as o, oi (o.value + '#' + oi)}
                                  <option value={String(o.value)} selected={inputVal(it, inp) === o.value}>
                                    {enumOptText(o)} ({o.value})
                                  </option>
                                {/each}
                              </select>
                            {:else}
                              <input
                                class="inp num"
                                type="text"
                                inputmode="decimal"
                                value={String(inputVal(it, inp))}
                                oninput={(e) => setInputVal(it, inp, (e.currentTarget as HTMLInputElement).value)}
                              />
                            {/if}
                          </label>
                        {/each}
                      </div>
                      <button class="apply danger" disabled={!cmdAvailable} onclick={() => askAction(it)}>
                        {it.label === undefined
                          ? t('full.full-big-c.editor.action.execute')
                          : defText(it.label, currentLocale())}{cmdAvailable
                          ? ''
                          : t('full.full-big-c.editor.action.disconnectedSuffix')}
                      </button>
                      {#if st.text !== ''}
                        <span
                          class="actstatus"
                          class:sending={st.cls === 'sending'}
                          class:done={st.cls === 'done'}
                          class:failed={st.cls === 'failed'}
                        >
                          {#if change}
                            <strong>
                              {shortestF32(change.before)} → {change.value}{change.force
                                ? t('full.full-big-c.editor.forceTagShort')
                                : ''}
                            </strong>
                            <button class="apply" onclick={() => undo(it.param)}>
                              {t('full.full-big-c.editor.btn.undo')}
                            </button>
                          {:else}
                            {st.text}
                          {/if}
                        </span>
                      {/if}
                      {#if actionNote !== null}<span class="bad">{msgText(actionNote)}</span>{/if}
                    </div>
                  {:else if it.type === 'enum'}
                    {@const enumVals = it.values ?? metas[it.param]?.values ?? []}
                    {#if enumVals.length === 0}
                      <!-- 拿不到枚举定义时不能给个空下拉：那和"参数不存在"没法区分。
                         但也不能只剩一句话 —— **枚举缺文档是常态**（PX4 的参数表里
                         有 740 个参数只有一句"Values:"后面什么都没有），
                         那样整行既看不到当前值也改不了，面板等于废了。
                         所以：参数存在就退回**按编号填的数字框**（写入的本来就是编号），
                         参数不存在才只说明。 -->
                      {#if metaState(it) === 'nofc'}
                        <span class="ro">{t('full.full-big-c.editor.meta.nofc')}</span>
                      {:else if metaState(it) === 'loading'}
                        <span class="ro">{t('full.full-big-c.editor.enum.loading')}</span>
                      {:else}
                        <input
                          class="inp num"
                          class:bad={!!invalid[it.param]}
                          type="text"
                          inputmode="decimal"
                          disabled={off}
                          title={t('full.full-big-c.editor.enum.title')}
                          value={draft[it.param] ??
                            (values[it.param] === null || values[it.param] === undefined
                              ? ''
                              : String(values[it.param]))}
                          oninput={(e) => onNumberInput(it, (e.currentTarget as HTMLInputElement).value)}
                          onkeydown={(e) => {
                            if (e.key === 'Enter') applyNumber(it);
                          }}
                        />
                        <span class="rng" title={metaHint(it)}>{t('full.full-big-c.editor.enum.noneHint')}</span>
                        <button class="apply" disabled={off} onclick={() => applyNumber(it)}>
                          {t('full.full-big-c.editor.btn.stage')}
                        </button>
                        {#if invalid[it.param] && canForce(it)}
                          <button class="apply force" disabled={off} onclick={() => applyNumber(it, true)}>
                            {t('full.full-big-c.editor.btn.force')}
                          </button>
                        {/if}
                      {/if}
                    {:else}
                      <select
                        class="inp"
                        disabled={off}
                        onchange={(e) => applyEnum(it, (e.currentTarget as HTMLSelectElement).value)}
                      >
                        {#if values[it.param] === null || values[it.param] === undefined}
                          <option value="">—</option>
                        {/if}
                        {#each enumVals as o, oi (o.value + '#' + oi)}
                          <option
                            value={String(o.value)}
                            selected={(staged[it.param]?.value ?? values[it.param]) === o.value}
                          >
                            {o.value} · {enumOptText(o)}
                          </option>
                        {/each}
                      </select>
                    {/if}
                  {:else if it.type === 'number'}
                    {@const rg = rangeOf(it)}
                    <input
                      class="inp num"
                      class:bad={!!invalid[it.param]}
                      type="text"
                      inputmode="decimal"
                      disabled={off}
                      value={draft[it.param] ??
                        (values[it.param] === null || values[it.param] === undefined ? '' : String(values[it.param]))}
                      oninput={(e) => onNumberInput(it, (e.currentTarget as HTMLInputElement).value)}
                      onkeydown={(e) => {
                        if (e.key === 'Enter') applyNumber(it);
                      }}
                    />
                    <span class="unit">{it.unit ?? metas[it.param]?.units ?? ''}</span>
                    {#if rg !== null}
                      <!-- 量程一直显示：不给范围的话，用户只能靠撞墙才知道边界在哪 -->
                      <span class="rng" class:over={outOfRange(it)} title={t('full.full-big-c.editor.range.title')}>
                        {rg[0]}–{rg[1]}
                      </span>
                    {/if}
                    <button class="apply" disabled={off} onclick={() => applyNumber(it)}>
                      {t('full.full-big-c.editor.btn.stage')}
                    </button>
                    {#if invalid[it.param] && canForce(it)}
                      <button
                        class="apply force"
                        disabled={off}
                        title={t('full.full-big-c.editor.force.title')}
                        onclick={() => applyNumber(it, true)}
                      >
                        {t('full.full-big-c.editor.btn.force')}
                      </button>
                    {/if}
                  {:else if it.type === 'bitmask'}
                    {@const bl = bitLabels(it)}
                    <div class="bits">
                      {#each bl.bits as b (b.bit)}
                        <label class="bit">
                          <input
                            type="checkbox"
                            disabled={off}
                            checked={(((bitDraft[it.param] ?? values[it.param] ?? 0) >> b.bit) & 1) === 1}
                            onchange={() => toggleBit(it, b.bit)}
                          />
                          <span>bit{b.bit} {enumOptText(b)}</span>
                        </label>
                      {/each}
                      {#if bl.bits.length === 0}
                        <span class="dim">{t('full.full-big-c.editor.bits.none')}</span>
                      {:else if bl.fromDef}
                        <span class="dim" title={t('full.full-big-c.editor.bits.fromDefTitle')}>
                          {t('full.full-big-c.editor.bits.fromDef')}
                        </span>
                      {/if}
                    </div>
                    <!-- 十进制快捷输入：pdef 说明、别人的配置、网上的建议给的都是这种数 -->
                    <input
                      class="inp num mask"
                      class:bad={!!invalid[it.param]}
                      type="text"
                      inputmode="numeric"
                      disabled={off}
                      title={t('full.full-big-c.editor.mask.title')}
                      value={maskText[it.param] ?? String(bitDraft[it.param] ?? values[it.param] ?? 0)}
                      oninput={(e) => onMaskInput(it, (e.currentTarget as HTMLInputElement).value)}
                      onkeydown={(e) => {
                        if (e.key === 'Enter') applyBits(it);
                      }}
                    />
                    <span class="cur">
                      = {bitDraft[it.param] ?? values[it.param] ?? 0}
                      {#if (bitDraft[it.param] ?? values[it.param] ?? 0) > 9}
                        <span class="dim">
                          · 0x{(bitDraft[it.param] ?? values[it.param] ?? 0).toString(16).toUpperCase()}
                        </span>
                      {/if}
                    </span>
                    <button class="apply" disabled={off} onclick={() => applyBits(it)}>
                      {t('full.full-big-c.editor.btn.stage')}
                    </button>
                  {:else if it.type === 'bool'}
                    <label class="sw">
                      <input
                        type="checkbox"
                        disabled={off}
                        checked={(staged[it.param]?.value ?? values[it.param] ?? 0) !== 0}
                        onchange={(e) => applyBool(it, (e.currentTarget as HTMLInputElement).checked)}
                      />
                      <span>
                        {t(
                          (staged[it.param]?.value ?? values[it.param] ?? 0) !== 0
                            ? 'full.full-big-c.editor.bool.on'
                            : 'full.full-big-c.editor.bool.off'
                        )}
                      </span>
                    </label>
                  {:else if it.type === 'string'}
                    <input class="inp" type="text" disabled={off} value={String(values[it.param] ?? '')} />
                  {:else}
                    <!-- readonly：带 label 的直接显示 label（比如"拆桨"这类只读警告），否则显示参数值 -->
                    <span class="ro">
                      {it.label === undefined ? displayValue(it) : defText(it.label, currentLocale())}
                    </span>
                  {/if}
                </div>

                <div
                  class="status"
                  class:sending={st.cls === 'sending'}
                  class:done={st.cls === 'done'}
                  class:failed={st.cls === 'failed'}
                >
                  {#if change}
                    <strong>
                      {shortestF32(change.before)} → {change.value}{change.force
                        ? t('full.full-big-c.editor.forceTagShort')
                        : ''}
                    </strong>
                    <button class="apply" onclick={() => undo(it.param)}>{t('full.full-big-c.editor.btn.undo')}</button>
                  {:else}
                    {st.text}
                  {/if}
                  {#if invalid[it.param]}
                    <span class="bad">
                      {t('full.full-big-c.editor.err.invalidPrefix', { msg: msgText(invalid[it.param]) })}
                    </span>
                  {/if}
                </div>
              </div>
            {/each}
          </section>
        {/each}
      {/if}
    </div>

    {#if confirmAction !== null}
      <div class="modal">
        <div class="box">
          <h4>
            ⚠ {confirmAction.label === undefined
              ? t('full.full-big-c.editor.confirm.title')
              : defText(confirmAction.label, currentLocale())}
          </h4>
          <!-- 弹的是 confirm 原文（按当前 locale 显示，不改写或省略） -->
          <p class="confirm">
            {confirmAction.confirm === undefined ? '' : defText(confirmAction.confirm, currentLocale())}
          </p>
          {#if confirmAction.danger}<p class="danger">{defText(confirmAction.danger, currentLocale())}</p>{/if}
          <div class="row">
            <button class="apply danger" onclick={runAction}>{t('full.full-big-c.editor.confirm.title')}</button>
            <button class="apply" onclick={() => (confirmAction = null)}>
              {t('full.full-big-c.editor.confirm.cancel')}
            </button>
          </div>
        </div>
      </div>
    {/if}
  </div>
{/if}

<style>
  .editor {
    position: relative;
    display: flex;
    flex-direction: column;
    height: 100%;
    min-height: 0;
    font-size: 11px;
  }
  .tools {
    flex-wrap: wrap;
    display: flex;
    align-items: center;
    gap: 6px;
    padding: 3px 6px;
    border-bottom: 1px solid #101a24;
    flex: 0 0 auto;
  }
  .deflock {
    font-size: 11px;
    color: #c9d7e2;
    padding: 2px 6px;
    border: 1px solid #24303d;
    border-radius: 3px;
    background: #0a1218;
  }
  .defsel {
    font: inherit;
    font-size: 11px;
    color: #c9d7e2;
    background: #0a1219;
    border: 1px solid #1b2a36;
    border-radius: 3px;
    padding: 1px 4px;
  }
  .tag {
    color: #5d7486;
    border: 1px solid #1b2a36;
    border-radius: 3px;
    padding: 0 5px;
    font-size: 10px;
  }
  .grow {
    flex: 1 1 auto;
  }
  .dim {
    color: #3f5567;
    font-size: 10px;
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
  }
  .danger {
    flex: 0 0 auto;
    padding: 5px 9px;
    background: #2a1a08;
    border-bottom: 1px solid #4a3a12;
    color: #ffb020;
    /* 10px 在 1080p 上太小、也太密；11px + 1.65 行高读起来松一些 */
    font-size: 11px;
    line-height: 1.65;
    font-family:
      ui-sans-serif,
      system-ui,
      -apple-system,
      'Segoe UI',
      'PingFang SC',
      'Microsoft YaHei',
      sans-serif;
  }
  /* `{@html}` 注入的 <strong> 不在 Svelte 的 CSS 作用域里，必须用 :global */
  .danger :global(strong) {
    /* 粗体在深色背景上用亮一档的同色，比 font-weight:bold 更清楚 */
    color: #ffd479;
    font-weight: 600;
  }
  .pnote {
    flex: 0 0 auto;
    padding: 5px 9px;
    background: #0d1a22;
    border-bottom: 1px solid #16222d;
    color: #9fb4c7;
    font-size: 11px;
    line-height: 1.65;
    font-family:
      ui-sans-serif,
      system-ui,
      -apple-system,
      'Segoe UI',
      'PingFang SC',
      'Microsoft YaHei',
      sans-serif;
  }
  .pnote :global(strong) {
    color: #d8e6f2;
    font-weight: 600;
  }
  .pnote.warn {
    background: #2a2113;
    border-bottom-color: #4a3a1d;
    color: #e0b04e;
  }
  .pnote.warn :global(strong) {
    color: #ffd479;
  }
  .body {
    flex: 1 1 auto;
    min-height: 0;
    overflow-y: auto;
    padding: 2px 6px 10px;
  }
  .group h3 {
    font-size: 11px;
    font-weight: 600;
    color: #79c0ff;
    margin: 8px 0 3px;
    border-bottom: 1px solid #16232e;
    padding-bottom: 2px;
  }
  .item {
    display: grid;
    grid-template-columns: minmax(150px, 1fr) minmax(180px, 1.4fr) minmax(110px, 0.9fr);
    gap: 6px;
    align-items: start;
    padding: 3px 0;
    border-bottom: 1px solid #0d161e;
  }
  .item.off {
    opacity: 0.45;
  }
  .left {
    display: flex;
    flex-direction: column;
    gap: 1px;
    min-width: 0;
  }
  .pname {
    color: #c9d7e2;
    font-family: ui-monospace, SFMono-Regular, Menlo, monospace;
    overflow: hidden;
    text-overflow: ellipsis;
  }
  .human,
  .help,
  .cond {
    color: #5d7486;
    font-size: 10px;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    /*
      **必须给中文字体回退。**
      这几列是中文文案（def 的 help / 元数据的人类名），
      不指定时浏览器会退到衬线体（宋体风格的 Times 中文替身），
      与等宽的参数名列并排看着像两个世界的字。
    */
    font-family: ui-sans-serif, system-ui, 'PingFang SC', 'Microsoft YaHei', sans-serif;
  }
  .cond {
    color: #ffb020;
  }
  .ctrl {
    display: flex;
    align-items: center;
    gap: 4px;
    flex-wrap: wrap;
    min-width: 0;
  }
  .inp {
    font: inherit;
    font-size: 11px;
    color: #c9d7e2;
    background: #0a1219;
    border: 1px solid #1b2a36;
    border-radius: 3px;
    padding: 1px 5px;
    min-width: 0;
    max-width: 140px;
  }
  .inp.num {
    width: 90px;
    text-align: right;
    font-variant-numeric: tabular-nums;
  }
  .inp.bad {
    border-color: #ff6b6b;
    color: #ff9d9d;
  }
  .unit,
  .cur {
    color: #5d7486;
    font-size: 10px;
  }
  .apply {
    font: inherit;
    font-size: 10px;
    color: #06090d;
    background: #35d07f;
    border: none;
    border-radius: 3px;
    padding: 2px 8px;
    cursor: pointer;
  }
  .apply:disabled {
    background: #1b3a2a;
    color: #4d6373;
    cursor: not-allowed;
  }
  /* 位掩码输入框：放得下 10 位数（4294967295）就行，别抢复选框的宽度 */
  .inp.num.mask {
    width: 9.5em;
    text-align: right;
    font-variant-numeric: tabular-nums;
  }
  /* 量程提示：常驻、不抢眼，越界时变黄 */
  .rng {
    color: #4a6070;
    font-size: 10px;
    font-variant-numeric: tabular-nums;
    white-space: nowrap;
  }
  .rng.over {
    color: #ffb020;
    font-weight: 600;
  }
  /* 强制暂存：橙色而不是绿色 —— 它是一个「明确越过文档」的动作 */
  .apply.force {
    background: #a86a12;
    color: #1a1206;
  }
  .apply.force:disabled {
    background: #3a2a14;
    color: #6b5a3d;
  }
  .bits {
    display: flex;
    flex-wrap: wrap;
    gap: 2px 10px;
  }
  .bit {
    display: inline-flex;
    align-items: center;
    gap: 3px;
    color: #8ea4b5;
    font-size: 10px;
    cursor: pointer;
  }
  .sw {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    color: #8ea4b5;
    cursor: pointer;
  }
  .ro {
    color: #8ea4b5;
    font-variant-numeric: tabular-nums;
  }
  .status {
    font-size: 10px;
    color: #4d6373;
    display: flex;
    flex-direction: column;
    gap: 1px;
    word-break: break-word;
  }
  .status.sending {
    color: #ffb020;
  }
  .status.done {
    color: #35d07f;
  }
  .status.failed {
    color: #ff6b6b;
  }
  .status .bad {
    color: #ff9d9d;
  }
  .empty {
    padding: 12px;
    color: #4d6373;
  }
  .act {
    display: flex;
    flex-direction: column;
    gap: 4px;
    width: 100%;
  }
  .actdanger {
    color: #ff6b6b;
    background: #1a0a0a;
    border: 1px solid #4a1212;
    border-radius: 3px;
    padding: 2px 6px;
    font-size: 10px;
  }
  .actinputs {
    display: flex;
    flex-wrap: wrap;
    gap: 4px 10px;
  }
  .actinput {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    font-size: 10px;
    color: #8ea4b5;
  }
  .apply.danger {
    background: #ff6b6b;
    color: #1a0505;
  }
  .apply.danger:disabled {
    background: #3a1414;
    color: #6b4a4a;
  }
  .actstatus {
    font-size: 10px;
  }
  .actstatus.sending {
    color: #ffb020;
  }
  .actstatus.done {
    color: #35d07f;
  }
  .actstatus.failed {
    color: #ff6b6b;
  }
  .modal {
    position: absolute;
    inset: 0;
    background: rgba(4, 7, 10, 0.75);
    display: flex;
    align-items: center;
    justify-content: center;
    z-index: 20;
  }
  .box {
    max-width: 360px;
    background: #0d1822;
    border: 1px solid #4a1212;
    border-radius: 6px;
    padding: 12px 14px;
    font-size: 11px;
    color: #c9d7e2;
    line-height: 1.6;
  }
  .box h4 {
    margin: 0 0 6px;
    color: #ff6b6b;
    font-size: 12px;
  }
  .box .confirm {
    margin: 4px 0;
    color: #c9d7e2;
  }
  .box .danger {
    margin: 4px 0;
    color: #ff9d9d;
    font-size: 10px;
  }
  .box .row {
    display: flex;
    gap: 8px;
    margin-top: 10px;
  }
  .item.changed {
    background: #19342f;
    box-shadow: inset 2px 0 #39d89c;
    padding-left: 6px;
  }
  .changed strong {
    color: #7de8c0;
  }
  .left .help,
  .left .human {
    white-space: normal;
    overflow-wrap: anywhere;
    color: #94adbf;
  }
  .editor {
    container-type: inline-size;
  }
  @container (max-width:620px) {
    .item {
      grid-template-columns: minmax(0, 1fr) minmax(0, 1.4fr);
    }
    .item .status {
      grid-column: 1/-1;
    }
    .item .status:empty {
      display: none;
    }
    .ctrl :global(.fsel-btn),
    .ctrl .inp {
      max-width: 100%;
      min-width: 0;
    }
  }
</style>
