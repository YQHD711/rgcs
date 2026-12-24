<script lang="ts">
  /**
   * 参数面板（S5，契约 proto/params.md）。
   *
   * 三条性能约束决定了实现形态：
   *   1. **5855 行不许有 5855 个 DOM 节点**：固定行高虚拟化，只渲染可见的十几行；
   *   2. **完整表本地中英文检索，加载中搜索在服务端**（§3 规则 5）：本地不发全量过滤请求，输入框 debounce 200 ms 后发 params.search；
   *   3. **元数据懒渲染**：documentation 是 2.42 MB 里的大头，只在这一行被选中时才渲染。
   *
   * **可写**（阶段 2）：点值就地编辑，回车提交。写入是串行的（proto/params.md §6）——
   * 上一条没回执时新请求会被服务端拒绝，所以这里先挡一道并给一句人话。
   *
   * 飞控会按 Range/Increment **取整**，所以 ack 回来的是飞控实际接受的值，
   * 可能和我们写的不同；界面上要显示那个值，不能拿我们的输入当结果。
   */
  import { MediaQuery } from 'svelte/reactivity';
  import { onMount } from 'svelte';
  import { docText, enumText, paramText, t, type MessageKey, type MessageParams } from '../../lib/i18n/lang.svelte';

  type UiNote = { key: MessageKey; params?: MessageParams };
  import Note from '../Note.svelte';
  import {
    acquireParams,
    currentRows,
    isWriteBusy,
    submitWrite,
    writeStateOf,
    formatValue,
    shortestF32,
    rereadParam,
    pendingParamValue,
    isSearchActive,
    paramsState,
    requestList,
    requestSearch,
    fullTableRows,
    isBaseTableReady,
    isListSyncing,
    type ParamEntry
  } from '../paramsFeed';
  import { createParamFavoritesStore, listFavorites, normalizeParamName } from '../../lib/paramFavorites';
  import { AUTOPILOT_UNKNOWN, autopilotName, isPx4, readAutopilot } from '../../lib/vehicleMode';
  import { currentVehicleInfo } from '../../lib/vehicleInfo';
  import { metaUpdateState, requestMetaUpdate } from '../paramsFeed';
  // 这个面板不读 config/panelId（数据在 paramsFeed 单例里），不声明 $props()。
  // 与 TablePanel / RawPanel 同一处理，注册表里对组件类型做了一次断言。

  const touch = new MediaQuery('(pointer: coarse)');
  const ROW_H = $derived(touch.current ? 38 : 22);
  const OVERSCAN = 8;

  let listEl: HTMLDivElement | undefined = $state();
  let scrollTop = $state(0);
  let viewportH = $state(400);

  // 过滤开关（低频，用户操作才变）
  let onlyWithValue = $state(false);
  let onlyMissingMeta = $state(false);
  /**
   * 是否显示高级/开发级参数（对应 MP 的 Ctrl+F）。
   *
   * 默认**只显示 Standard**：5855 条里大部分是 Advanced/Dev，全列出来会把人淹了。
   * MP 也是这个设计——Ctrl+F 之前你只能看到常用的那部分。
   */
  let showAdvanced = $state(false);
  /** 当前过滤的分组（一级或二级都存这里，用 sub 区分） */
  let groupFilter = $state('');
  /** 非空表示 groupFilter 是二级分组名 */
  let subFilter = $state('');
  let keyword = $state('');

  // ---- 收藏（Favorites）：按参数名全局保存在 localStorage，面板只镜像一份 $state ----
  const favStore = createParamFavoritesStore();
  /** 已收藏的参数名（统一大写规范化）；每次 toggle 换新集合以触发响应式更新 */
  let favoriteNames = $state<ReadonlySet<string>>(new Set());
  /** 当前是否处于「收藏视图」：只显示收藏参数，独立于搜索/高级/有值筛选 */
  let showFavorites = $state(false);
  /** 收藏视图下完整参数表尚未就绪（正在接收 params.list 全量流或等待重拉） */
  let favLoading = $state(false);
  /** 当前固件参数表里实际存在的收藏条数（不受收藏内关键词/分组筛选影响） */
  let favFoundCount = $state(0);
  /** 收藏了、但当前固件参数表里不存在的参数名（视图里忽略并提示） */
  let favMissing = $state<string[]>([]);

  // 行数据：每次刷新从 paramsFeed 取当前列表，再按开关过滤
  let rows = $state<ParamEntry[]>([]);
  /**
   * 两级分组树：一级按第一段（ATC/MOT），二级按前两段（ATC_RAT/ATC_ANG）。
   * 5855 条参数分到 156 个一级组，其中 ATC 一组就占 500 多条——
   * 一级列表能定位到"哪一类"，二级才能定位到"哪个子模块"。
   */
  let groups = $state<{ name: string; count: number; subs: { name: string; count: number }[] }[]>([]);
  /** 已展开的一级分组（折叠状态不放响应式，避免每次 refresh 重算） */
  let expanded = $state<Record<string, boolean>>({});
  let selected = $state<ParamEntry | null>(null);
  let readOnlyHint = $state<UiNote | null>(null);
  const readOnlyHintText = $derived(readOnlyHint ? t(readOnlyHint.key, readOnlyHint.params) : '');

  // 统计（10 Hz 刷新）
  let stat = $state({
    stage: 'idle' as string,
    received: 0,
    total: 0,
    metaPages: 0,
    metaPageCount: 0,
    valuesChunks: 0,
    valuesChunkCount: 0,
    firstInteractiveMs: 0,
    allMetaMs: 0,
    searchMs: 0,
    searchPages: 0,
    rowCount: 0,
    withValueCount: 0,
    /** 全集里**有元数据**的条数。PX4 接进来时这个数会是 0 —— 那是面板要说的事 */
    metaCount: 0,
    /** 全集条数（未过滤） */
    allCount: 0
  });

  /** 当前固件（HEARTBEAT.autopilot）。-1 = 还没收到心跳 */
  let ap = $state(AUTOPILOT_UNKNOWN);
  let px4 = $state(false);
  /** 元数据来源（`params.meta-source` 帧）：哪份文件、什么版本、多少条 */
  let metaSrc = $state<{ label: string; version: string; count: number; path: string } | null>(null);
  /**
   * 元数据更新状态的**响应式镜像**。
   *
   * `metaUpdateState` 在 `paramsFeed.ts` 里是普通对象（不是 `$state`），
   * 它自己的属性变化不会触发重渲染——点击那一下能显示「下载中」
   * （事件处理器本身会触发一次刷新），但**几十秒后异步回来的结果不会上屏**。
   * 所以在这里镜像一份，靠 `rebuild()` 的定时器带上去。
   */
  let upd = $state({ phase: 'idle' as string, bytes: 0, count: 0, error: '', backup: null as string | null });
  /**
   * 用户是否主动选择"不看元数据、只看原始名字+数字"。
   *
   * **列表何时隐藏由 `!hasMeta` 决定，不由这个标志决定**——
   * 它只在「一条元数据都没有」时作为用户的手动开关（"我就要看裸数字"）。
   * 有元数据时列表永远显示，这个标志不起作用。
   *
   * 以前默认 false 意味着"接 PX4 就默认看不到参数"，现在有 88% 覆盖率了，
   * 再那样等于把可用功能藏起来。
   */
  let rawShown = $state(false);

  /**
   * 覆盖率视图：pdef 元数据与**飞控实际参数表**的匹配度。
   *
   * 两种来源，优先服务端：
   *   * `params.coverage`（权威）：服务端同时握着完整 pdef 索引与飞控值快照，
   *     两个分母它都数得准；
   *   * 本地统计（回落）：真链路在参数还没拉到时服务端也发 0/0，
   *     本地只能统计「服务端已经给过的那部分」，但在分页收齐后结论一致。
   *
   * 为什么需要它：仓库里的 pdef 与固件不是同一版（实测那份 pdef 4691 条、
   * 跨版本合并，而 SITL 4.7.2 只有 1351 条、WPNAV_* 全无）。不把这件事说出来，
   * 用户会把「没有人类名 / 没有单位」当成参数本身的属性。
   */
  let cov = $state({
    fromServer: false,
    /** 飞控实际参数条数（0 = 还没拉到，谈不上覆盖率） */
    fw: 0,
    matched: 0,
    missing: 0,
    pdefTotal: 0,
    stale: 0,
    ratio: 0,
    missingSamples: [] as string[],
    staleSamples: [] as string[]
  });
  /** 当前固件的一句话标识（来自 vehicle.info；没有就如实说未知） */
  let fwLabel = $state<UiNote | null>({ key: 'full.full-big-b.params.fw.unknown' });
  const fwLabelText = $derived(fwLabel ? t(fwLabel.key, fwLabel.params) : '');

  /** 覆盖率低于这个比例就在面板顶部报警（0.8 —— 五分之一以上的参数没有元数据就算「明显不匹配」） */
  /**
   * pdef 里「飞控没有」的比例超过这个值就提示。
   *
   * 0.5 的依据：这份 pdef 跨了多个固件代次，实测 74% 是陈旧的。
   * 低于一半还算正常（不同编译配置的参数本来就互斥），超过一半说明
   * 整份表与当前固件不是一代。
   */
  const STALE_HIGH = 0.5;
  const LOW_COVERAGE = 0.8;

  let refreshTimer = 0;
  /** rebuild 时顺手算出的"有值条数"，避免再遍历一遍 5855 条 */
  let totalWithValue = 0;
  /** 同上：有元数据的条数 / 全集条数 */
  let totalWithMeta = 0;
  let totalAll = 0;
  /**
   * 本地覆盖率统计（rebuild 里顺手算，不额外遍历）：
   *   matched = 既有值又有元数据 / missing = 有值没元数据 / stale = 有元数据没值
   */
  let localCov = { matched: 0, missing: 0, stale: 0, missingSamples: [] as string[], staleSamples: [] as string[] };

  /** 本地搜索同时匹配原名、中文和英文。 */
  function matchesKeyword(e: ParamEntry, kw: string): boolean {
    if (kw === '') return true;
    if (e.name.toLowerCase().includes(kw)) return true;
    if (e.meta === null) return false;
    return [e.meta.human_name, e.meta.human_name_en, e.meta.documentation, e.meta.documentation_en]
      .join(' ')
      .toLowerCase()
      .includes(kw);
  }

  function rebuild(): void {
    //
    // `paramsState` 是普通对象（不是 `$state`），直接读它不会触发重渲染。
    // 所以每次 rebuild 把元数据来源镜像到这个 `$state` 里。
    metaSrc = paramsState.metaSource;
    //
    // ⚠ 这里读的必须是 `metaUpdateState`（模块级的普通对象），**不能是 `upd` 自己**。
    // 之前一次批量替换把这段里的 `metaUpdateState.phase` 也换成了 `upd.phase`，
    // 于是变成自己读自己——`upd` 永远是初始的 idle，界面上什么都看不到。
    upd = {
      phase: metaUpdateState.phase,
      bytes: metaUpdateState.bytes,
      count: metaUpdateState.count,
      error: metaUpdateState.error,
      backup: metaUpdateState.backup
    };
    const favoriteMode = showFavorites;
    const baseReady = isBaseTableReady();
    // 收藏视图用忽略搜索替换的全量基表；只有全量流收完才过滤，避免把分页半成品当全集
    const all = baseReady ? fullTableRows() : favoriteMode ? [] : currentRows();
    const kw = keyword.trim().toLowerCase();
    const out: ParamEntry[] = [];
    // 原生 Map：这是每次刷新重建的临时聚合表，不需要任何响应式语义
    // eslint-disable-next-line svelte/prefer-svelte-reactivity
    const groupMap = new Map<string, { count: number; withValue: number; subs: Map<string, number> }>();
    let withValue = 0;
    let withMeta = 0;
    let counted = 0;
    // 本地覆盖率（只在服务端没给 params.coverage 时用作回落）
    let covMatched = 0;
    let covMissing = 0;
    let covStale = 0;
    const covMissingSamples: string[] = [];
    const covStaleSamples: string[] = [];
    // 原生 Set：只是一次 rebuild 内的临时去重表，不需要响应式语义
    // eslint-disable-next-line svelte/prefer-svelte-reactivity
    const favoriteFound = new Set<string>();
    let favoriteFoundCount = 0;

    for (let i = 0; i < all.length; i++) {
      const e = all[i];
      if (e === undefined) continue;
      const hasVal = e.value !== null;
      if (hasVal) withValue++;
      counted++;
      if (e.meta !== null) withMeta++;
      // 覆盖率的两个方向要分开数，它们说的不是一件事：
      //   有值没元数据 -> 只显示裸名字（新固件新增参数）；
      //   有元数据没值 -> 列出来但写不进去（旧版残留参数）。
      if (hasVal && e.meta !== null) {
        covMatched++;
      } else if (hasVal) {
        covMissing++;
        if (covMissingSamples.length < 5) covMissingSamples.push(e.name);
      } else if (e.meta !== null) {
        covStale++;
        if (covStaleSamples.length < 5) covStaleSamples.push(e.name);
      }
      if (favoriteMode) {
        if (!baseReady) continue;
        const favKey = normalizeParamName(e.name);
        if (!favoriteNames.has(favKey)) continue;
        if (!favoriteFound.has(favKey)) {
          favoriteFound.add(favKey);
          favoriteFoundCount++;
        }
        // 收藏视图的分组树只统计收藏参数；高级/有值开关不参与（收藏必须完整可见）
        let fg = groupMap.get(e.group);
        if (fg === undefined) {
          fg = { count: 0, withValue: 0, subs: new Map() };
          groupMap.set(e.group, fg);
        }
        fg.count++;
        if (hasVal) fg.withValue++;
        fg.subs.set(e.sub, (fg.subs.get(e.sub) ?? 0) + 1);
        // 分组与关键词是「收藏内的进一步筛选」：默认全空时显示全部收藏
        if (groupFilter !== '' && e.group !== groupFilter) continue;
        if (subFilter !== '' && e.sub !== subFilter) continue;
        if (!matchesKeyword(e, kw)) continue;
        out.push(e);
        continue;
      }
      if (onlyMissingMeta && (!hasVal || e.meta !== null)) continue;
      // 分组统计要基于未过滤的全集，否则点了分组之后其他组会消失
      let g = groupMap.get(e.group);
      if (g === undefined) {
        g = { count: 0, withValue: 0, subs: new Map() };
        groupMap.set(e.group, g);
      }
      g.count++;
      if (hasVal) g.withValue++;
      g.subs.set(e.sub, (g.subs.get(e.sub) ?? 0) + 1);

      if (baseReady && kw && !matchesKeyword(e, kw)) continue;
      if (onlyWithValue && !hasVal) continue;
      if (groupFilter !== '' && e.group !== groupFilter) continue;
      if (subFilter !== '' && e.sub !== subFilter) continue;
      // 高级参数过滤：只认 'Standard' 与缺省；Advanced / Dev / Mandatory 都藏起来
      if (!showAdvanced) {
        const u = e.meta?.user;
        if (u !== undefined && u !== 'Standard') continue;
      }
      out.push(e);
    }

    rows = out;
    if (favoriteMode) {
      favLoading = !baseReady;
      favFoundCount = baseReady ? favoriteFoundCount : 0;
      // 缺失名单始终按完整基表核对，不受收藏内关键词/分组筛选影响
      favMissing = baseReady ? listFavorites(favoriteNames).filter((n) => !favoriteFound.has(n)) : [];
    }
    totalWithValue = withValue;
    totalWithMeta = withMeta;
    totalAll = counted;
    localCov = {
      matched: covMatched,
      missing: covMissing,
      stale: covStale,
      missingSamples: covMissingSamples,
      staleSamples: covStaleSamples
    };
    const gs = Array.from(groupMap.entries())
      .map(([name, v]) => ({
        name,
        count: v.count,
        subs: Array.from(v.subs.entries())
          .map(([s, c]) => ({ name: s, count: c }))
          .sort((a, b) => b.count - a.count)
      }))
      .sort((a, b) => b.count - a.count);
    groups = gs;
  }

  /** 点二级分组：同时定住父组，避免别的组同名子模块混进来 */
  function pickSub(parent: string, sub: string): void {
    const same = groupFilter === parent && subFilter === sub;
    groupFilter = same ? '' : parent;
    subFilter = same ? '' : sub;
    rebuild();
  }

  function refresh(): void {
    // 收藏视图依赖完整基表：若上一轮全量流已结束但快照不完整（例如加载中途被搜索打断），
    // 在这里补拉一次；requestList 会立刻置 listSyncing，不会每 100 ms 重复发。
    if (showFavorites && !isBaseTableReady() && !isListSyncing()) requestList();
    const s = paramsState;
    stat = {
      stage: s.stage,
      received: s.received,
      total: s.total,
      metaPages: s.metaPages,
      metaPageCount: s.metaPageCount,
      valuesChunks: s.valuesChunks,
      valuesChunkCount: s.valuesChunkCount,
      firstInteractiveMs: s.firstMetaAt > 0 && s.requestAt > 0 ? Math.round(s.firstMetaAt - s.requestAt) : 0,
      allMetaMs: s.lastMetaAt > 0 && s.requestAt > 0 ? Math.round(s.lastMetaAt - s.requestAt) : 0,
      searchMs: s.searchDoneAt > 0 && s.searchStartedAt > 0 ? +(s.searchDoneAt - s.searchStartedAt).toFixed(1) : 0,
      searchPages: s.searchPages,
      rowCount: 0,
      withValueCount: 0,
      metaCount: 0,
      allCount: 0
    };
    // 固件从心跳里现读（readAutopilot 读写入端，不依赖本面板 commit 遥测）
    ap = readAutopilot();
    px4 = isPx4(ap);
    // 固件版本走 vehicle.info（心跳里没有版本号）：面板据此说清「跟哪个版本不匹配」
    const v = currentVehicleInfo();
    fwLabel =
      v === null
        ? { key: 'full.full-big-b.params.fw.unknown' }
        : { key: 'full.full-big-b.params.fw.value', params: { version: v.fw_name + ' ' + v.fw_version } };
    rebuild();
    refreshCoverage();
    stat = {
      ...stat,
      rowCount: rows.length,
      withValueCount: totalWithValue,
      metaCount: totalWithMeta,
      allCount: totalAll
    };
  }

  /**
   * 刷新覆盖率视图：服务端 `params.coverage` 优先，没有就用本地统计。
   *
   * 服务端的 `fw_count == 0` 表示「一个参数都还没拉到」——那不是低覆盖率，是还没有数据，
   * 所以这时也回落到本地（本地此时同样是 0，界面不会报警，见 coverageLow）。
   */
  function refreshCoverage(): void {
    const srv = paramsState.coverage;
    if (srv !== null && srv.fw_count > 0) {
      cov = {
        fromServer: true,
        fw: srv.fw_count,
        matched: srv.matched,
        missing: srv.missing_meta,
        pdefTotal: srv.pdef_total,
        stale: srv.pdef_stale,
        ratio: srv.ratio,
        missingSamples: srv.missing_samples,
        staleSamples: srv.stale_samples
      };
      return;
    }
    const fw = localCov.matched + localCov.missing;
    cov = {
      fromServer: false,
      fw,
      matched: localCov.matched,
      missing: localCov.missing,
      // 注意用 `totalWithMeta`（rebuild 刚算出来的）而不是 `stat.metaCount`：
      // stat 在 refresh 里是先清零、再在本函数之后才回填的，读它会拿到上一轮的 0。
      pdefTotal: totalWithMeta,
      stale: localCov.stale,
      ratio: fw > 0 ? localCov.matched / fw : 0,
      missingSamples: localCov.missingSamples,
      staleSamples: localCov.staleSamples
    };
  }

  /**
   * 是否要显示「元数据与固件不匹配」的警告条。
   *
   * 三个条件缺一不可：
   *   1. 拉取已完成 —— 拉到一半时覆盖率天然偏低，那时报警是在冤枉 pdef；
   *   2. 不是 PX4 —— PX4 有自己的横幅（那边是「完全另一套参数体系」，不是「版本不匹配」）；
   *   3. 已知至少一个飞控参数 —— 一个参数都没有时谈不上覆盖率。
   *
   * **除了覆盖率，还要看 pdef 里的陈旧比例。**
   *
   * 实测（ArduCopter 4.7.2 SITL + 仓库这份 pdef）：
   *   飞控 1351 个参数，1207 个有元数据 -> 覆盖率 **89.3%**，不触发覆盖率告警
   *   但 pdef 4691 条里有 **3484 条飞控根本没有**（74%）
   *
   * 也就是说只看覆盖率会漏掉真正的问题：**参数列表里七成是幽灵**——
   * 它们挂在列表里，用户改了却被飞控拒绝，很容易以为是自己操作错了。
   * 所以任一条件成立就提示：覆盖率低，**或** 陈旧比例高。
   */
  /**
   * 当前固件有没有可用的元数据。
   *
   * **这是 PX4 相关逻辑的真正判据**，不是「固件是不是 PX4」。
   * 以前写成 `if (px4) 就说没有元数据`——那时确实没有（只有 pdef）。
   * 现在仓库带了 `data/px4-parameters.xml`（PX4 官方那份，与 QGC 用的是同一文件），
   * 实测 1.15 版覆盖了飞控 1200 个参数里的 88%，把整块提示逻辑判死是错的。
   */
  const hasMeta = $derived(stat.metaCount > 0);

  /**
   * 元数据版本与飞控固件版本的**次版本号差**。
   *
   * 判据只比次版本：`PX4 1.15` 对 `PX4 1.18.0-rc` -> 差 3。
   * 差 1 个通常只是新增参数没说明（功能照常，不用管）；
   * 差 2 个以上说明这份表是另一代的，值得提示。
   *
   * 在**前端**算而不是后端：`ui.vehicle.fw_version` 与 `metaSource.version`
   * 两个数界面都已经有了，为这个再加一帧不值。
   */
  const metaStale = $derived.by(() => {
    const v = currentVehicleInfo();
    if (metaSrc === null || metaSrc.version === '' || v === null) return false;
    const a = minorOf(metaSrc.version);
    const b = minorOf(v.fw_version);
    if (a === null || b === null) return false;
    return b - a >= 2;
  });

  /** 从 `PX4 1.15` / `PX4 1.18.0-rc` 里取次版本号 */
  function minorOf(s: string): number | null {
    const m = /(\d+)\.(\d+)/.exec(s);
    return m === null ? null : Number(m[2]);
  }

  function currentMinor(): number | null {
    const v = currentVehicleInfo();
    return v === null ? null : minorOf(v.fw_version);
  }

  function coverageLow(): boolean {
    // 没有元数据时由另一块横幅说明，这里只管「有元数据但覆盖不全」
    if (!hasMeta || stat.stage !== 'done' || cov.fw <= 0) return false;
    if (cov.ratio < LOW_COVERAGE) return true;
    // 陈旧比例：pdef 有、飞控没有的那批占 pdef 的比例
    // **PX4 不适用**：它的 parameters.xml 是「全部板型」的总表（3092 条），
    // 而一块板只上报其中一千多个 —— 61% 的 stale 是设计如此，不是固件与文档脱节。
    // ArduPilot 的 pdef 才是「该机型全量」，stale 高确实意味着 pdef 是旧版。
    if (px4) return false;
    const staleRatio = cov.pdefTotal > 0 ? cov.stale / cov.pdefTotal : 0;
    return staleRatio > STALE_HIGH;
  }

  /** 覆盖率百分比（整数，界面文案用） */
  function coveragePct(): number {
    return Math.round(cov.ratio * 100);
  }

  /** 名字列表 → 「A / B / C 等」的一段话；没有就返回空串 */
  function sampleText(names: string[]): string {
    if (names.length === 0) return '';
    return names.join(' / ') + (names.length >= 5 ? t('full.full-big-b.params.sample.etc') : '');
  }

  onMount(() => {
    // localStorage 不可用/内容损坏时 load 返回空集合，之后 toggle 自动退化为内存集合
    favoriteNames = favStore.load();
    const release = acquireParams();
    // Ctrl+F（macOS 上 Cmd+F）切高级参数，与 MP 一致。
    // preventDefault 是必要的：否则浏览器打开自己的查找框。
    const onKey = (e: KeyboardEvent) => {
      if ((e.ctrlKey || e.metaKey) && (e.key === 'f' || e.key === 'F')) {
        e.preventDefault();
        showAdvanced = !showAdvanced;
        refresh();
      }
    };
    window.addEventListener('keydown', onKey);
    refreshTimer = window.setInterval(() => {
      if (!document.hidden) refresh();
    }, 250);
    refresh();

    let ro: ResizeObserver | null = null;
    if (listEl !== undefined && typeof ResizeObserver !== 'undefined') {
      ro = new ResizeObserver(() => {
        viewportH = listEl?.clientHeight ?? 400;
      });
      ro.observe(listEl);
      viewportH = listEl.clientHeight;
    }
    return () => {
      window.removeEventListener('keydown', onKey);
      window.clearInterval(refreshTimer);
      ro?.disconnect();
      release();
    };
  });

  // ---- 搜索：debounce 200 ms，走服务端 ----
  let debounceTimer = 0;
  function onKeyword(v: string): void {
    keyword = v;
    window.clearTimeout(debounceTimer);
    if (showFavorites) {
      // 收藏视图：不发服务端搜索，只在已加载的收藏集合里本地筛选（保留 200 ms 防抖）
      debounceTimer = window.setTimeout(() => {
        if (showFavorites) refresh();
      }, 200);
      return;
    }
    debounceTimer = window.setTimeout(() => {
      if (v.trim() === '' || isBaseTableReady()) {
        requestSearch('');
        refresh();
        return;
      }
      requestSearch(v, 200);
      // 服务端 1 ms 就回，但要等它真正到（下一轮宏任务）再重建一次，
      // 不能等 100 ms 的定时器 —— 那会把"搜索响应"变成 100 ms 起步。
      window.setTimeout(refresh, 0);
      window.setTimeout(refresh, 20);
    }, 200);
  }

  function pickGroup(g: string): void {
    const same = groupFilter === g && subFilter === '';
    groupFilter = same ? '' : g;
    subFilter = '';
    rebuild();
    rebuild();
  }

  function toggleOnlyValue(): void {
    onlyWithValue = !onlyWithValue;
    rebuild();
  }

  /** 某参数当前是否已收藏（按规范化名字比较） */
  function favoriteOf(name: string): boolean {
    return favoriteNames.has(normalizeParamName(name));
  }

  /**
   * 点星标：纯本地切换收藏，不选中行、不进编辑态、不提交写入。
   * mousedown 的 preventDefault 还会阻止正在编辑的输入框失焦，
   * 因此即便这一行正开着编辑器，点收藏也不会触发 onblur → commitEdit → submitWrite。
   */
  function onToggleFavorite(name: string, ev: MouseEvent): void {
    ev.preventDefault();
    ev.stopPropagation();
    favoriteNames = favStore.toggle(name);
    if (showFavorites) {
      // 最后一个收藏被取消后，收藏内的分组筛选不再有意义
      if (favoriteNames.size === 0) {
        groupFilter = '';
        subFilter = '';
      }
      refresh();
    }
  }

  /**
   * 切换收藏视图。
   *   * 进入：清空服务端搜索与分组，确保先看到**全部**收藏；全量基表尚未就绪且没有在拉时补拉一次。
   *   * 退出：恢复正常视图；收藏内输入的关键词变成普通服务端搜索词重新下发。
   */
  function toggleFavoritesView(): void {
    showFavorites = !showFavorites;
    window.clearTimeout(debounceTimer);
    if (showFavorites) {
      keyword = '';
      groupFilter = '';
      subFilter = '';
      requestSearch('');
      if (!isBaseTableReady() && !isListSyncing()) requestList();
      refresh();
      return;
    }
    favLoading = false;
    if (keyword.trim() !== '' && !isBaseTableReady()) {
      requestSearch(keyword, 200);
      window.setTimeout(refresh, 0);
      window.setTimeout(refresh, 20);
    }
    refresh();
  }

  /** 阶段 1 只读：不请求写入，只给一句明确的话 */
  /** 进入编辑态时自动聚焦（不用 autofocus：Svelte 会报 a11y 警告） */
  function focusOnMount(node: HTMLInputElement): { destroy(): void } {
    node.focus();
    node.select();
    return { destroy() {} };
  }

  /** 正在编辑的参数名（null = 没在编辑） */
  let editing: string | null = $state(null);
  let editText = $state('');
  /**
   * 进入编辑时的原值。用来避免「点开看一眼又点走」触发一次真实 PARAM_SET ——
   * 真机上每次写入都是对飞控的实操作，不该因为误点就发出去。
   */
  let editOriginal = $state<number | null>(null);

  /** 点值进入编辑态；回车提交，Esc 取消。 */
  function beginEdit(e: ParamEntry): void {
    if (readOnlyHint !== null) readOnlyHint = null;
    editing = e.name;
    editOriginal = e.value;
    // 用 f32 最短表示填框：`String(0.135f32)` 是 0.13500000536441803，
    // 用户点开编辑框看到的就是一串魔法数字（Mission Planner / QGC 都是 0.135）。
    const integer = e.mavType != null && e.mavType >= 1 && e.mavType <= 8;
    const draft = pendingParamValue(e.name) ?? e.value;
    editText = draft === null ? '' : integer || isMaskParam(e) ? String(draft) : shortestF32(draft);
    initialEditText = editText;
  }
  let initialEditText = '';

  /**
   * 这个参数能不能用下拉编辑。
   *
   * 只有「有枚举定义」**且当前值就在枚举里**才给下拉：否则下拉框会默认选中第一项，
   * 用户一打开就成了「改值」，回车直接写进飞控——这是真机上的错误写入。
   * 当前值是位掩码组合（如 EKF2_EV_CTRL=15）时 values 里没有这一项，自动回落到输入框。
   */
  function selectOptions(e: ParamEntry): { value: number; text: string; text_en?: string }[] | null {
    if (isMaskParam(e)) return null;
    const vs = e.meta?.values;
    if (vs === undefined || vs.length === 0) return null;
    if (e.value === null) return vs;
    const cur = e.value;
    return vs.some((v) => Math.abs(v.value - cur) < 1e-6) ? vs : null;
  }

  /**
   * 位掩码浮层：**当前在编辑哪个参数**（null = 没开）。
   *
   * 为什么要有它：位掩码参数（`LOG_BITMASK`、`EK3_GPS_CHECK`、`SERVO_FTW_MASK`…）
   * 的真实含义是「第几位代表哪一项」，光看 `180222` 谁也判断不出来。
   * Mission Planner 的「Set Bitmask」弹窗就是干这个的 —— 这里对齐它。
   */
  let maskFor = $state<string | null>(null);

  /** 这一行是不是位掩码：pdef 给了位定义，或者名字本身就叫 MASK / BITMASK / OPTIONS */
  function isMaskParam(e: ParamEntry): boolean {
    if ((e.meta?.bitmask?.length ?? 0) > 0) return true;
    if ((e.meta?.values?.length ?? 0) > 0) return false;
    return /(_MASK|BITMASK|_OPTIONS)$/.test(e.name);
  }

  /** 浮层里要画的位：优先用 pdef 的位说明，没有就给 32 个裸位（和 MP 一样的退路） */
  function maskBits(e: ParamEntry): { bit: number; text: string }[] {
    const fromMeta = e.meta?.bitmask;
    if (fromMeta !== undefined && fromMeta.length > 0) return fromMeta;
    return Array.from({ length: 32 }, (_, i) => ({ bit: i, text: 'bit' + i }));
  }

  /** 浮层操作的那个值：编辑态用草稿，否则用飞控值 */
  function maskValue(e: ParamEntry): number {
    const raw = editing === e.name ? editText : (e.value ?? 0);
    const v = Number(raw);
    return Number.isFinite(v) ? v >>> 0 : 0;
  }

  /** 勾/取消某一位：合成新值并回填到输入框（写不写由用户点「应用」决定） */
  function toggleMaskBit(e: ParamEntry, bit: number): void {
    const bits = maskValue(e) ^ (1 << bit);
    const next = e.mavType === 6 ? bits : bits >>> 0;
    editText = String(next);
  }

  function openMask(e: ParamEntry): void {
    if (editing !== e.name) beginEdit(e);
    maskFor = e.name;
  }

  function closeMask(): void {
    maskFor = null;
  }

  /** 浮层里点「应用」：把合成的值真正写进飞控 */
  function applyMask(): void {
    const name = maskFor;
    if (name === null) return;
    if (String(editText).trim() === '') return;
    const v = Number(editText);
    if (!Number.isInteger(v) || v < -2147483648 || v > 4294967295) {
      readOnlyHint = { key: 'full.full-big-b.params.readonly.maskRange' };
      return;
    }
    maskFor = null;
    if (Number.isFinite(v) && v !== editOriginal) submitWrite(name, v);
    editing = null;
  }

  function commitEdit(): void {
    // 位掩码浮层开着时**不要**提交：浮层里的复选框会夺走输入框的焦点，
    // 而 onblur 会把「勾到一半」的值写进飞控。
    if (maskFor !== null) return;
    const name = editing;
    if (name === null) return;
    if (editText === initialEditText) {
      editing = null;
      return;
    }
    if (String(editText).trim() === '') {
      readOnlyHint = { key: 'full.full-big-b.params.readonly.empty' };
      return;
    }
    const val = Number(editText);
    if (!Number.isFinite(val)) {
      readOnlyHint = { key: 'full.full-big-b.params.readonly.notNumber' };
      return;
    }
    readOnlyHint = null;
    // 没改就不写：真机上每次 PARAM_SET 都是对飞控的实操作
    if (val !== editOriginal) submitWrite(name, val);
    editing = null;
  }

  /** 写入状态的简短文字（只在 related 参数上显示） */
  function writeHint(name: string): string {
    const w = writeStateOf(name);
    if (w === undefined) return '';
    if (w.phase === 'sending')
      return w.status === 'pending'
        ? t('full.full-big-b.params.write.sendingPending')
        : t('full.full-big-b.params.write.waitingSend');
    if (w.phase === 'failed') return t('full.full-big-b.params.write.failed', { error: w.error });
    if (w.phase === 'done')
      return w.status === 'read'
        ? t('full.full-big-b.params.write.readBack', { value: w.value ?? '', ms: Math.round(w.elapsedMs) })
        : t('full.full-big-b.params.write.matched', { value: w.value ?? '', ms: Math.round(w.elapsedMs) });
    return '';
  }

  const selectedWriteHint = $derived(stat && selected ? writeHint(selected.name) : '');
  const parameterRequestBusy = $derived(stat && isWriteBusy());
  const selectedDraft = $derived(stat && selected ? pendingParamValue(selected.name) : undefined);

  const startIndex = $derived(Math.max(0, Math.floor(scrollTop / ROW_H) - OVERSCAN));
  const endIndex = $derived(Math.min(rows.length, Math.ceil((scrollTop + viewportH) / ROW_H) + OVERSCAN));
  const visible = $derived(rows.slice(startIndex, endIndex));

  function onScroll(): void {
    if (!listEl) return;
    scrollTop = listEl.scrollTop;
    viewportH = listEl.clientHeight;
  }

  function progressText(): string {
    if (stat.stage === 'idle') return t('full.full-big-b.params.progress.idle');
    const total = stat.total > 0 ? String(stat.total) : t('full.full-big-b.params.progress.unknown');
    return stat.stage + ' · ' + stat.received + ' / ' + total;
  }

  /**
   * 「人类名」列在没有元数据时说什么。
   *
   * 两种「没有」必须分开说：
   *   * PX4 → 「无 PX4 元数据」（我们手上根本没有这份 pdef，参数本身完全正常）；
   *   * ArduPilot → 「pdef 里没有这个名字」：这一行是因为**飞控报了它**才存在的，
   *     所以真相是「我们的元数据里没有它」，而**不是**「飞控没有这个参数」。
   *
   * 曾经这里写的是「该固件无此参数」—— 在 pdef 是旧版的场景下（飞控 4.7.2、pdef 更老）
   * 那句话把因果关系说反了：飞控明明有这个参数，反而是我们的文档落后。
   */
  function humanNameOf(e: ParamEntry): string {
    if (e.meta !== null) return paramText(e.meta);
    if (px4) return t('full.full-big-b.params.human.noMetaPx4');
    return stat.stage === 'done'
      ? t('full.full-big-b.params.human.notInPdef')
      : t('full.full-big-b.params.human.loading');
  }

  /** 详情面板的说明文字，同 [`humanNameOf`] 的理由 */
  function docOf(e: ParamEntry): string {
    if (e.meta?.documentation !== undefined) {
      return docText(e.meta, e.meta.documentation);
    }
    if (px4) return t('full.full-big-b.params.doc.noMetaPx4');
    return t('full.full-big-b.params.doc.noDescription');
  }
</script>

<div class="params">
  <div class="tools">
    <input
      class="kw"
      type="search"
      placeholder={showFavorites
        ? t('full.full-big-b.params.explore.placeholderFav')
        : t('full.full-big-b.params.explore.placeholderAll')}
      value={keyword}
      oninput={(e) => onKeyword((e.currentTarget as HTMLInputElement).value)}
    />
    <button
      class="tb favsw"
      class:on={showFavorites}
      aria-pressed={showFavorites}
      title={showFavorites
        ? t('full.full-big-b.params.explore.favTitleExit')
        : t('full.full-big-b.params.explore.favTitleEnter')}
      onclick={toggleFavoritesView}
    >
      {showFavorites ? t('full.full-big-b.params.explore.favOn') : t('full.full-big-b.params.explore.favOff')}{t(
        'full.full-big-b.params.explore.favCount',
        { n: favoriteNames.size }
      )}
    </button>
    <button
      class="tb"
      class:on={onlyWithValue}
      title={showFavorites
        ? t('full.full-big-b.params.explore.onlyValueTitleFav')
        : t('full.full-big-b.params.explore.onlyValueTitle')}
      onclick={toggleOnlyValue}
    >
      {t('full.full-big-b.params.explore.onlyValue')}
    </button>
    <button
      class="tb"
      disabled={showFavorites}
      class:on={onlyMissingMeta && !showFavorites}
      title={t('full.full-big-b.params.explore.missingMetaTitle')}
      onclick={() => {
        onlyMissingMeta = !onlyMissingMeta;
        groupFilter = subFilter = '';
        rebuild();
      }}
    >
      {t('full.full-big-b.params.explore.missingMetaLabel', { n: Math.max(0, cov.fw - cov.matched) })}
    </button>
    <!--
      手动兜底：飞控重启后元数据还在缓存里、值却是空的，自动重拉只在
      「链路状态变化」时触发；链路一直连着（gcsd 的 udpin 不会断）时它不会触发，
      这时点一下这个按钮就能重新发 PARAM_REQUEST_LIST。
    -->
    <button class="tb" title={t('full.full-big-b.params.explore.refetchTitle')} onclick={() => requestList()}>
      {t('full.full-big-b.params.explore.refetch')}
    </button>
    <button
      class="tb"
      class:on={showAdvanced}
      title={t('full.full-big-b.params.explore.advancedTitle')}
      onclick={() => {
        showAdvanced = !showAdvanced;
        refresh();
      }}
    >
      {showAdvanced
        ? t('full.full-big-b.params.explore.advancedShown')
        : t('full.full-big-b.params.explore.advancedHidden')}
    </button>
    {#if showFavorites}
      <span class="tag favtag" title={t('full.full-big-b.params.explore.favTagTitle')}>
        {t('full.full-big-b.params.explore.favTagText', { shown: rows.length, total: favoriteNames.size })}
      </span>
    {/if}
    {#if isSearchActive()}
      <span class="tag">
        {t('full.full-big-b.params.explore.searchResult')}{#if stat.searchPages > 1}{t(
            'full.full-big-b.params.explore.searchPages',
            { n: stat.searchPages }
          )}{/if}
      </span>
      <button
        class="tb"
        onclick={() => {
          onKeyword('');
        }}
      >
        {t('full.full-big-b.params.explore.searchClear')}
      </button>
    {/if}
    {#if groupFilter !== ''}
      <span class="tag">{t('full.full-big-b.params.explore.groupTag', { name: groupFilter })}</span>
      <button class="tb" onclick={() => pickGroup(groupFilter)}>
        {t('full.full-big-b.params.explore.groupClear')}
      </button>
    {/if}
    <!--
      空闲时这里**不留常驻文字**。原来写的是「阶段 1 只读」，而参数写入早已实现
      （beginEdit → 串行写队列 → params.set），用户每次打开都会看到一句与事实相反的话，
      以为参数改不了。readOnlyHint 只在输入校验失败时出现，那时才需要占这个位置。
    -->
    <span class="grow"></span>
    {#if editing && String(editText).trim() && Number(editText) !== editOriginal}
      <span class="stat warn">
        {editing} · {editOriginal ?? '—'} → {editText} · {maskFor
          ? t('full.full-big-b.params.explore.editApply')
          : t('full.full-big-b.params.explore.editHint')}
      </span>
    {/if}
    {#if readOnlyHint !== null}<span class="stat warn">{readOnlyHintText}</span>{/if}
  </div>

  <!--
    元数据与固件不匹配的警告条（**如实告知，不假装修好了**）。

    为什么必须有：仓库里的 pdef 与飞控固件不是同一版。旧固件有、新固件没有的参数
    会照常列出来但写不进去；新固件新增的参数只有裸名字。用户看得见这两件事，
    但不知道原因，就会以为「参数本来就是这样」或者「面板坏了」。

    为什么用醒目的底色而不是一行小灰字：这是「数据不完整」而不是「正在加载」，
    不该被当成会自己消失的临时状态。

    为什么阈值是 80%：低于这个比例时「没有人类名/单位」已经是列表里的常态，
    而不是零星几个边角参数 —— 那才是需要解释的情况。
  -->
  {#if coverageLow()}
    <Note title={t('full.full-big-b.params.cov.title', { pct: coveragePct(), stale: cov.stale })} tone="warn">
      {#if cov.ratio < LOW_COVERAGE}
        <b>
          {t('full.full-big-b.params.cov.headingMismatch', { matched: cov.matched, fw: cov.fw, pct: coveragePct() })}
        </b>
      {:else}
        <b>
          {t('full.full-big-b.params.cov.headingStale', {
            pct: ((cov.stale * 100) / Math.max(1, cov.pdefTotal)).toFixed(0),
            stale: cov.stale,
            total: cov.pdefTotal
          })}
        </b>
      {/if}
      <span>
        {t('full.full-big-b.params.cov.summaryPre')}<b>{fwLabelText}</b>{t(
          'full.full-big-b.params.cov.summaryBeforeStale',
          {
            pct: coveragePct(),
            matched: cov.matched,
            fw: cov.fw,
            total: cov.pdefTotal,
            stale: cov.stale
          }
        )}{#if cov.staleSamples.length > 0}{t('full.full-big-b.params.cov.samplePrefix')}<code>
            {sampleText(cov.staleSamples)}
          </code>{t('full.full-big-b.params.cov.sampleSuffix')}{/if}{t('full.full-big-b.params.cov.summaryBetween', {
          missing: cov.missing
        })}{#if cov.missingSamples.length > 0}{t('full.full-big-b.params.cov.samplePrefix')}<code>
            {sampleText(cov.missingSamples)}
          </code>{t('full.full-big-b.params.cov.sampleSuffix')}{/if}{t('full.full-big-b.params.cov.summaryEnd')}
      </span>
      <span>
        <b>{t('full.full-big-b.params.cov.causeTitle')}</b>{t('full.full-big-b.params.cov.causeAfterTitle')}<code>
          data/apm.pdef.xml
        </code>{t('full.full-big-b.params.cov.causeAfterFile')}<b>{t('full.full-big-b.params.cov.causeOld')}</b>{t(
          'full.full-big-b.params.cov.causeAfterOld'
        )}<code>PSC_POSXY_P</code> / <code>WPNAV_SPEED</code>{t('full.full-big-b.params.cov.causeAfterOldNames')}<code>
          PSC_NE_*
        </code>{t('full.full-big-b.params.cov.causeAfterNewName')}
      </span>
      <span>
        <b>{t('full.full-big-b.params.cov.impactTitle')}</b>{t('full.full-big-b.params.cov.impactBeforeValid', {
          missing: cov.missing
        })}<b>{t('full.full-big-b.params.cov.impactValid')}</b>{t('full.full-big-b.params.cov.impactAfterValid', {
          stale: cov.stale
        })}
      </span>
      {#if !cov.fromServer}
        <span class="dim">{t('full.full-big-b.params.cov.localOnly')}</span>
      {/if}
    </Note>
  {/if}
  <!--
    **这份元数据一条都没对上**时的说明。

    注意判据是 `!hasMeta`（有没有元数据），**不是**「固件是不是 PX4」。
    以前写成 `{#if px4}`——那时仓库只有 pdef（ArduPilot 的），PX4 确实没元数据。
    现在带了 `data/px4-parameters.xml`，1.15 版实测覆盖飞控 1200 个参数中的 88%，
    整块判死 PX4 是错的。真一条都对不上时（元数据文件没加载 / 版本差太远）才显示。
  -->
  {#if !hasMeta && stat.stage === 'done' && stat.allCount > 0}
    <Note
      title={t('full.full-big-b.params.metaNone.title', { fw: autopilotName(ap), count: stat.allCount })}
      tone="warn"
    >
      <b>{t('full.full-big-b.params.metaNone.heading', { fw: autopilotName(ap) })}</b>
      <span>{t('full.full-big-b.params.metaNone.body', { count: stat.allCount })}</span>
      <span class="dim">{t('full.full-big-b.params.metaNone.dim')}</span>
      <button class="tb" onclick={() => (rawShown = !rawShown)}>
        {rawShown ? t('full.full-big-b.params.metaNone.rawHide') : t('full.full-big-b.params.metaNone.rawShow')}
      </button>
    </Note>
  {/if}

  <div class="stats">
    <span class:ok={stat.stage === 'done'}>{progressText()}</span>
    <!--
      元数据来源：哪份文件、什么版本、多少条。

      放在 stats 第一行而不是折叠里：用户看到参数没有人类名时，
      需要立刻知道「我现在用的是哪份表」，否则无从判断该做什么。
    -->
    {#if metaSrc !== null}
      <span class="src" title={metaSrc.path}>
        {metaSrc.label}{#if metaSrc.version !== ''}
          <b>{metaSrc.version}</b>{/if}{t('full.full-big-b.params.metaSource.count', { n: metaSrc.count })}
      </span>
      {#if metaStale}
        <!--
          元数据比飞控旧两代以上。
          不说「请更新」——用户可能就想要这份；说清差在哪、怎么补。
        -->
        <span class="stale" title={t('full.full-big-b.params.metaSource.staleTitle')}>
          {t('full.full-big-b.params.metaSource.staleText', {
            n: String((currentMinor() ?? 0) - (minorOf(metaSrc.version) ?? 0))
          })}
        </span>
      {/if}
      <!--
        更新按钮：下载在**服务端**做（ureq），先解析校验再替换，
        换完要重启 gcsd 才生效（元数据启动时加载一次）。
        这些都写进 title，否则用户会以为点了没反应。
      -->
      <button
        class="upd"
        disabled={upd.phase === 'running'}
        title={t('full.full-big-b.params.metaUpdate.title')}
        onclick={() => requestMetaUpdate(metaSrc !== null && metaSrc.label.includes('PX4') ? 'px4' : 'ardupilot')}
      >
        {#if upd.phase === 'running'}
          {t('full.full-big-b.params.metaUpdate.running')}
        {:else if upd.phase === 'done'}
          {t('full.full-big-b.params.metaUpdate.done', { n: upd.count })}
        {:else if upd.phase === 'failed'}
          {t('full.full-big-b.params.metaUpdate.failed')}
        {:else}
          {t('full.full-big-b.params.metaUpdate.button')}
        {/if}
      </button>
    {/if}
    {#if upd.phase === 'done' && upd.bytes > 0}
      <span class="updok" title={upd.backup ?? ''}>
        {t('full.full-big-b.params.metaUpdate.downloaded', { kb: Math.round(upd.bytes / 1024) })}
      </span>
    {/if}
    {#if upd.phase === 'failed'}
      <span class="upderr" title={upd.error}>
        {t('full.full-big-b.params.metaUpdate.error', { error: upd.error.slice(0, 40) })}
      </span>
    {/if}
    <span>
      {t('full.full-big-b.params.stats.metaPages', { pages: stat.metaPages, total: stat.metaPageCount || 0 })}
    </span>
    <!-- 有元数据的参数条数：PX4 接进来时这个数是 0/全部，是"缺元数据"的客观证据而不是猜测 -->
    <span class:warn={px4 && stat.allCount > 0 && stat.metaCount === 0}>
      {t('full.full-big-b.params.stats.withMeta')} <b>{stat.metaCount}</b>{#if stat.allCount > 0}
        / {stat.allCount}{/if}
    </span>
    <!-- 覆盖率常态也显示：数字本身是客观证据，不必等到报警线以下才给出来 -->
    {#if cov.fw > 0}
      <span class:warn={coverageLow()} title={t('full.full-big-b.params.stats.coverageTitle')}>
        {t('full.full-big-b.params.stats.coverage')} <b>{coveragePct()}%</b>{t(
          'full.full-big-b.params.stats.coverageDetail',
          { matched: cov.matched, fw: cov.fw }
        )}
      </span>
    {/if}
    <span>
      {t('full.full-big-b.params.stats.values', { chunks: stat.valuesChunks, total: stat.valuesChunkCount || 0 })}
    </span>
    <span>{t('full.full-big-b.params.stats.firstInteractive')} <b>{stat.firstInteractiveMs} ms</b></span>
    <span>{t('full.full-big-b.params.stats.allMeta')} <b>{stat.allMetaMs} ms</b></span>
    <span>{t('full.full-big-b.params.stats.search')} <b>{stat.searchMs} ms</b></span>
    <span>
      {t('full.full-big-b.params.stats.rows')} <b>{stat.rowCount}</b>{t('full.full-big-b.params.stats.rowsWithValue', {
        n: stat.withValueCount
      })}
    </span>
    <span class="dim">{t('full.full-big-b.params.stats.dom', { n: visible.length })}</span>
  </div>

  {#if !hasMeta && stat.stage === 'done' && stat.allCount > 0 && !rawShown}
    <!-- 说明都在上面的横幅里，这里只说"为什么是空的"，不重复一遍 -->
    <div class="missing">
      {t('full.full-big-b.params.missing.text')}
    </div>
  {:else}
    <div class="body">
      <div class="groups">
        <div class="gh">
          {showFavorites ? t('full.full-big-b.params.groups.favTitle') : t('full.full-big-b.params.groups.title')}{t(
            'full.full-big-b.params.groups.count',
            { n: groups.length }
          )}
        </div>
        {#each groups as g (g.name)}
          <!-- 一级：点名字过滤整组，点箭头展开子模块 -->
          <div class="grow1">
            <button
              class="gitem"
              class:on={groupFilter === g.name && subFilter === ''}
              onclick={() => pickGroup(g.name)}
            >
              <span class="gn">{g.name}</span>
              <span class="gc">{g.count}</span>
            </button>
            {#if g.subs.length > 1}
              <button
                class="gexp"
                title={expanded[g.name]
                  ? t('full.full-big-b.params.groups.collapse')
                  : t('full.full-big-b.params.groups.expand')}
                onclick={() => (expanded = { ...expanded, [g.name]: !expanded[g.name] })}
              >
                {expanded[g.name] ? '▾' : '▸'}
              </button>
            {/if}
          </div>
          {#if expanded[g.name] && g.subs.length > 1}
            {#each g.subs as s (s.name)}
              <button
                class="gitem sub"
                class:on={groupFilter === g.name && subFilter === s.name}
                onclick={() => pickSub(g.name, s.name)}
              >
                <span class="gn">{s.name}</span>
                <span class="gc">{s.count}</span>
              </button>
            {/each}
          {/if}
        {/each}
      </div>

      <div class="table">
        {#if isWriteBusy() || readOnlyHint !== null}
          <div class="wline">
            {#if isWriteBusy()}{t('full.full-big-b.params.table.serialWrite')}{/if}
            {#if readOnlyHint !== null}<span class="err">{readOnlyHintText}</span>{/if}
          </div>
        {/if}
        {#if showFavorites && favoriteNames.size > 0}
          {#if favLoading}
            <div class="favinfo">
              {t('full.full-big-b.params.fav.loadingCheck', { progress: progressText() })}
            </div>
          {:else if favMissing.length > 0}
            <div class="favinfo warn">
              {t('full.full-big-b.params.fav.missing', {
                n: favMissing.length,
                list: sampleText(favMissing.slice(0, 5))
              })}
            </div>
          {/if}
        {/if}
        <div class="thead">
          <span class="c-fav-h" aria-hidden="true"></span>
          <span class="c-name">{t('full.full-big-b.params.col.name')}</span>
          <span class="c-val">{t('full.full-big-b.params.col.value')}</span>
          <span class="c-unit">{t('full.full-big-b.params.col.unit')}</span>
          <span class="c-human">{t('full.full-big-b.params.col.description')}</span>
        </div>
        <div class="list" bind:this={listEl} onscroll={onScroll}>
          {#if rows.length === 0}
            <div class="empty">
              {#if showFavorites}
                {#if favoriteNames.size === 0}
                  {t('full.full-big-b.params.empty.noFav')}
                {:else if favLoading}
                  {t('full.full-big-b.params.empty.favLoading', { progress: progressText() })}
                {:else if favFoundCount === 0}
                  {t('full.full-big-b.params.empty.favNone', { n: favoriteNames.size })}
                {:else if keyword.trim() !== ''}
                  {t('full.full-big-b.params.empty.favNoMatch', { kw: keyword.trim() })}{#if groupFilter !== ''}{t(
                      'full.full-big-b.params.empty.groupSuffix',
                      { g: groupFilter }
                    )}{/if}
                {:else if groupFilter !== ''}
                  {#if subFilter !== ''}{t('full.full-big-b.params.empty.favGroupSub', {
                      g: groupFilter,
                      sub: subFilter
                    })}{:else}{t('full.full-big-b.params.empty.favGroupOnly', { g: groupFilter })}{/if}
                {:else}
                  {t('full.full-big-b.params.empty.favGeneric')}
                {/if}
              {:else if stat.stage === 'idle' || stat.stage === 'fetching'}
                {#if stat.stage === 'idle'}{t('full.full-big-b.params.empty.idle')}{:else}{t(
                    'full.full-big-b.params.empty.fetching'
                  )}{/if}
              {:else if keyword.trim()}
                {t('full.full-big-b.params.empty.noMatch', { kw: keyword })}
              {:else}
                {t('full.full-big-b.params.empty.none')}
              {/if}
            </div>
          {:else}
            <div style="height:{startIndex * ROW_H}px"></div>
            {#each visible as e (e.name)}
              {@const opts = selectOptions(e)}
              {@const fav = favoriteOf(e.name)}
              <div class="row" class:sel={selected?.name === e.name} style="height:{ROW_H}px">
                <button
                  class="fav"
                  class:on={fav}
                  title={fav ? t('full.full-big-b.params.fav.remove') : t('full.full-big-b.params.fav.add')}
                  aria-label={fav ? t('full.full-big-b.params.fav.remove') : t('full.full-big-b.params.fav.add')}
                  aria-pressed={fav}
                  onmousedown={(ev) => ev.preventDefault()}
                  onclick={(ev) => onToggleFavorite(e.name, ev)}
                >
                  {fav ? '★' : '☆'}
                </button>
                <!-- title 给完整名：列宽有限，长参数名（ATC_RAT_PIT_FLTD 之类）会被截断，
             hover 至少要能看到全名，否则无从判断是哪个参数 -->
                <button class="c-name" title={e.name} onclick={() => (selected = e)}>{e.name}</button>
                {#if editing === e.name}
                  {#if opts !== null}
                    <!-- 枚举型参数给下拉：不用记数字。切到 EN 时选项文字自动变英文原文 -->
                    <select
                      class="c-val edit"
                      bind:value={editText}
                      onchange={commitEdit}
                      onblur={commitEdit}
                      onkeydown={(ev) => {
                        if (ev.key === 'Escape') editing = null;
                      }}
                    >
                      {#each opts as v, vi (v.value + '#' + vi)}
                        <option value={String(v.value)}>{v.value} · {enumText(v)}</option>
                      {/each}
                    </select>
                  {:else}
                    <input
                      class="c-val edit"
                      bind:value={editText}
                      use:focusOnMount
                      onblur={commitEdit}
                      onkeydown={(ev) => {
                        if (ev.key === 'Enter') commitEdit();
                        if (ev.key === 'Escape') editing = null;
                      }}
                    />
                    {#if isMaskParam(e)}
                      <!-- 位掩码：给一个「按位勾选」的入口（对标 MP 的 Set Bitmask 弹窗）。
                           mousedown 阻止默认行为，免得输入框先 blur 把半成品写出去 -->
                      <button
                        class="bits-btn"
                        title={t('full.full-big-b.params.bits.title')}
                        onmousedown={(ev) => ev.preventDefault()}
                        onclick={() => openMask(e)}
                      >
                        {t('full.full-big-b.params.bits.button')}
                      </button>
                    {/if}
                  {/if}
                {:else}
                  <button
                    class="c-val"
                    class:warn={writeStateOf(e.name)?.phase === 'failed'}
                    class:ok={writeStateOf(e.name)?.phase === 'done'}
                    title={writeHint(e.name) || formatValue(e)}
                    onclick={() => (isMaskParam(e) ? openMask(e) : beginEdit(e))}
                  >
                    {formatValue(e)}
                  </button>
                {/if}
                <span class="c-unit">{e.meta?.units ?? ''}</span>
                <!-- 说明列也加 title：列宽有上限，hover 要看得到全文 -->
                <span class="c-human" title={humanNameOf(e)}>{humanNameOf(e)}</span>
              </div>
            {/each}
            <div style="height:{Math.max(0, (rows.length - endIndex) * ROW_H)}px"></div>
          {/if}
        </div>
      </div>
    </div>
  {/if}

  {#if selected !== null}
    <div class="detail">
      <div class="dhead">
        <b>{selected.name}</b>
        <span>{paramText(selected.meta)}</span>
        <span class="grow"></span>
        {#if selectedDraft !== undefined}
          <button
            class="tb"
            disabled={parameterRequestBusy}
            onclick={() => {
              if (selected && selectedDraft !== undefined) submitWrite(selected.name, selectedDraft);
              refresh();
            }}
          >
            {t('full.full-big-b.params.detail.retryDraft')}
          </button>
        {/if}
        <button
          class="tb"
          disabled={parameterRequestBusy}
          onclick={() => {
            if (selected) rereadParam(selected.name);
            refresh();
          }}
        >
          {t('full.full-big-b.params.detail.reread')}
        </button>
        <button class="tb" onclick={() => (selected = null)}>{t('full.full-big-b.params.detail.close')}</button>
      </div>
      <div class="dbody">
        <div class="kv"><span>{t('full.full-big-b.params.detail.current')}</span><b>{formatValue(selected)}</b></div>
        {#if selectedWriteHint}<div class="kv" role="status">{selectedWriteHint}</div>{/if}
        <div class="kv"><span>{t('full.full-big-b.params.detail.unit')}</span><b>{selected.meta?.units || '—'}</b></div>
        <div class="kv">
          <span>{t('full.full-big-b.params.detail.range')}</span><b>
            {selected.meta?.range ? selected.meta.range[0] + ' … ' + selected.meta.range[1] : '—'}
          </b>
        </div>
        <div class="kv">
          <span>{t('full.full-big-b.params.detail.step')}</span><b>{selected.meta?.increment ?? '—'}</b>
        </div>
        <div class="kv">
          <span>{t('full.full-big-b.params.detail.userLevel')}</span><b>{selected.meta?.user ?? '—'}</b>
        </div>
        {#if selected.meta?.values && selected.meta.values.length > 0}
          <div class="kv">
            <span>{t('full.full-big-b.params.detail.enum')}</span><b>
              {selected.meta.values.map((v) => v.value + '=' + enumText(v)).join(' / ')}
            </b>
          </div>
        {/if}
        {#if selected.meta?.bitmask && selected.meta.bitmask.length > 0}
          <div class="kv">
            <span>{t('full.full-big-b.params.detail.bitmask')}</span><b>
              {selected.meta.bitmask.map((b) => 'bit' + b.bit + '=' + b.text).join(' / ')}
            </b>
          </div>
        {/if}
        <!-- documentation 只在这一行被选中时才渲染：2.42 MB 里大头就是它 -->
        <div class="doc">{docOf(selected)}</div>
      </div>
    </div>
  {/if}

  <!-- ===== 位掩码浮层（对标 Mission Planner 的 Set Bitmask） ===== -->
  {#if maskFor !== null}
    {@const me = rows.find((r) => r.name === maskFor)}
    {#if me !== undefined}
      {@const masks = maskBits(me)}
      {@const cur = maskValue(me)}
      <div class="mask-scrim" role="presentation"></div>
      <div class="mask-pop" role="dialog" aria-label={t('full.full-big-b.params.mask.aria', { name: me.name })}>
        <div class="mask-hd">
          <b>{me.name}</b>
          <span class="mask-sub">{paramText(me.meta)}</span>
          <span class="mask-grow"></span>
          <span class="mask-cur">= {cur} · 0x{cur.toString(16).toUpperCase()}</span>
        </div>
        <div class="mask-grid">
          {#each masks as b (b.bit)}
            <label class="mask-item">
              <input type="checkbox" checked={((cur >> b.bit) & 1) === 1} onchange={() => toggleMaskBit(me, b.bit)} />
              <span class="mask-bit">bit{b.bit}</span>
              <span class="mask-text">{b.text}</span>
            </label>
          {/each}
        </div>
        <div class="mask-ft">
          <button class="tb" onclick={closeMask}>{t('full.full-big-b.params.mask.cancel')}</button>
          <button class="tb go" onclick={applyMask}>{t('full.full-big-b.params.mask.apply')}</button>
        </div>
      </div>
    {/if}
  {/if}
</div>

<style>
  /* ---- 位掩码浮层 ---- */
  .mask-scrim {
    position: fixed;
    inset: 0;
    background: #0006;
    z-index: 400;
  }
  .mask-pop {
    position: fixed;
    z-index: 401;
    left: 50%;
    top: 12%;
    transform: translateX(-50%);
    width: min(680px, calc(100vw - 32px));
    max-height: 72vh;
    display: flex;
    flex-direction: column;
    gap: 8px;
    padding: 10px 12px;
    background: #0b1723;
    border: 1px solid #1d3a52;
    border-radius: 8px;
    box-shadow: 0 12px 40px #000c;
    font-size: 12px;
  }
  .mask-hd {
    display: flex;
    align-items: baseline;
    gap: 8px;
  }
  .mask-sub {
    color: #7d97ab;
    font-size: 11px;
  }
  .mask-grow {
    flex: 1;
  }
  .mask-cur {
    color: #8aa4bb;
    font-family: ui-monospace, monospace;
    font-size: 11px;
  }
  .mask-grid {
    display: grid;
    grid-template-columns: repeat(auto-fill, minmax(190px, 1fr));
    gap: 2px 10px;
    overflow: auto;
    padding: 2px 0;
  }
  .mask-item {
    display: flex;
    align-items: center;
    gap: 5px;
    cursor: pointer;
    line-height: 1.7;
  }
  .mask-bit {
    color: #5d7486;
    font-family: ui-monospace, monospace;
    font-size: 10px;
    min-width: 3.2em;
  }
  .mask-text {
    color: #cfe3f3;
    font-size: 11px;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .mask-ft {
    display: flex;
    justify-content: flex-end;
    gap: 8px;
  }
  .tb.go {
    background: #35d07f;
    color: #06090d;
    border-color: #35d07f;
  }
  .bits-btn {
    font: inherit;
    font-size: 10px;
    color: #8ea4b5;
    background: #16222e;
    border: 1px solid #24303d;
    border-radius: 3px;
    padding: 1px 5px;
    cursor: pointer;
    flex: 0 0 auto;
  }

  .params {
    display: flex;
    flex-direction: column;
    height: 100%;
    min-height: 0;
    font-size: 11px;
    /* 让下面的 @container 能按**面板自身**宽度判断，而不是窗口宽度——
       面板可以被拆成任意宽窄，窗口宽不代表面板宽。 */
    container-type: inline-size;
    container-name: paramspanel;
  }
  .tools {
    display: flex;
    align-items: center;
    gap: 5px;
    padding: 3px 5px;
    border-bottom: 1px solid #101a24;
    flex-wrap: wrap;
    flex: 0 0 auto;
  }
  .kw {
    font: inherit;
    font-size: 11px;
    color: #c9d7e2;
    background: #0a1219;
    border: 1px solid #1b2a36;
    border-radius: 3px;
    padding: 2px 6px;
    width: 250px;
  }
  .tb {
    font: inherit;
    font-size: 11px;
    color: #8ea4b5;
    background: #0a1219;
    border: 1px solid #1b2a36;
    border-radius: 3px;
    padding: 2px 7px;
    cursor: pointer;
  }
  .tb.on {
    color: #06090d;
    background: #35d07f;
    border-color: #35d07f;
  }
  .tag {
    color: #ffb020;
    border: 1px solid #4a3a12;
    border-radius: 3px;
    padding: 0 5px;
    font-size: 11px;
  }
  .grow {
    flex: 1 1 auto;
  }
  .stat {
    color: #5d7486;
    font-size: 11px;
    white-space: nowrap;
  }
  .stat.warn {
    color: #ffb020;
  }
  /*
     * 「元数据不完整」的警告条，两处共用：
     *   * PX4：仓库里根本没有 PX4 的 pdef（0 条能对上）；
     *   * `.cov`：pdef 与固件不是同一版（覆盖率低，见 coverageLow）。
     * **故意用醒目的底色而不是一行小灰字**：这两种都是面板的**默认状态**，
     * 用户必须一眼知道缺什么，而不是以为面板还没加载完。
     */
  .missing {
    flex: 1 1 auto;
    padding: 14px;
    color: #5d7486;
    font-size: 11px;
    line-height: 1.7;
  }
  .stats {
    display: flex;
    gap: 12px;
    padding: 2px 6px;
    color: #5d7486;
    font-size: 11px;
    border-bottom: 1px solid #101a24;
    overflow-x: auto;
    white-space: nowrap;
    flex: 0 0 auto;
  }
  .stats b {
    color: #c9d7e2;
  }
  .stats .ok {
    color: #35d07f;
  }
  .stats .dim {
    color: #3f5567;
  }
  /* 元数据来源：用偏冷的蓝，与后面的统计项在视觉上分组 */
  .stats .src {
    color: #4aa3ff;
    font-family: ui-monospace, monospace;
    font-size: 11px;
  }
  .stats .src b {
    color: #8ec7ff;
  }
  /* 版本陈旧提示：黄色警示但不刺眼（缺的只是说明，功能照常） */
  .stats .stale {
    color: #d9a441;
    font-size: 11px;
  }
  /* 更新按钮：小、靠右、与统计项同一行；禁用时不要变成灰底（会显得像坏了） */
  .stats .upd {
    background: #12202c;
    color: #8ec7ff;
    border: 1px solid #2f557f;
    border-radius: 3px;
    font-size: 11px;
    padding: 1px 7px;
    cursor: pointer;
    font-family: ui-sans-serif, system-ui, 'PingFang SC', 'Microsoft YaHei', sans-serif;
  }
  .stats .upd:hover:not(:disabled) {
    background: #1b3550;
    color: #cfe3f5;
  }
  .stats .upd:disabled {
    opacity: 0.6;
    cursor: default;
  }
  .stats .updok {
    color: #35d07f;
    font-size: 11px;
  }
  .stats .upderr {
    color: #ff8c8c;
    font-size: 11px;
  }
  .body {
    flex: 1 1 auto;
    min-height: 0;
    display: flex;
  }
  .groups {
    width: 108px;
    flex: 0 0 auto;
    border-right: 1px solid #101a24;
    overflow-y: auto;
    padding: 2px 0;
  }
  .gh {
    color: #4d6373;
    font-size: 11px;
    padding: 2px 6px;
  }
  .grow1 {
    display: flex;
    align-items: stretch;
  }
  .grow1 .gitem {
    flex: 1;
    min-width: 0;
  }
  .gexp {
    width: 1.2rem;
    background: none;
    border: none;
    color: #5d7486;
    cursor: pointer;
    font-size: 11px;
    padding: 0;
  }
  .gexp:hover {
    color: #8aa4bb;
  }
  .gitem.sub {
    padding-left: 1.4rem;
    font-size: 11px;
  }

  .gitem {
    display: flex;
    justify-content: space-between;
    width: 100%;
    font: inherit;
    font-size: 11px;
    color: #8ea4b5;
    background: transparent;
    border: none;
    padding: 1px 6px;
    cursor: pointer;
    text-align: left;
  }
  .gitem:hover {
    background: #0d1822;
  }
  .gitem.on {
    background: #10202c;
    color: #35d07f;
  }
  .gc {
    color: #4d6373;
  }
  .table {
    flex: 1 1 auto;
    min-width: 0;
    display: flex;
    flex-direction: column;
  }
  .thead {
    display: grid;
    /*
      四列的最小宽度都是有依据的：
        参数名 260px  最长的一批（ATC_RAT_PIT_FLTD 16 字符）在更窄处会被截成 `..._FLTD`
        值      90px  够放 -0.30000001192
        单位    46px  % / deg/s / Hz
        说明   180px  比这更窄就只剩 `Throttle ...`，等于没信息
      总最小宽约 600px；面板比这还窄时整体横向滚动，而不是把每列都挤扁。
      **不能靠 ellipsis 解决问题**——截断的说明文字和没有说明等价。
    */
    grid-template-columns: 18px minmax(200px, 260px) 90px 46px minmax(180px, 1fr);
    gap: 6px;
    padding: 2px 6px;
    color: #4d6373;
    font-size: 11px;
    border-bottom: 1px solid #101a24;
    flex: 0 0 auto;
  }
  .list {
    flex: 1 1 auto;
    min-height: 0;
    /* 面板窄到放不下四列最小宽时横向滚动，而不是把说明列挤没 */
    overflow: auto;
    contain: strict;
  }
  .row {
    display: grid;
    grid-template-columns: 18px minmax(200px, 260px) 90px 46px minmax(180px, 1fr);
    gap: 6px;
    align-items: center;
    padding: 0 6px;
    border-bottom: 1px solid #0d161e;
  }
  .row:hover {
    background: #0d1822;
  }
  .row.sel {
    background: #10202c;
  }
  .c-fav-h {
    width: 18px;
  }
  /* 收藏星标：纯本地状态，按钮永远可点（不受读写/只读模式影响） */
  .fav {
    font: inherit;
    font-size: 12px;
    line-height: 1;
    color: #4d6373;
    background: none;
    border: none;
    padding: 0;
    text-align: center;
    cursor: pointer;
  }
  .fav:hover,
  .fav.on {
    color: #ffb020;
  }
  .c-name {
    font: inherit;
    font-size: 11px;
    color: #79c0ff;
    background: none;
    border: none;
    padding: 0;
    text-align: left;
    cursor: pointer;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .c-name:hover {
    color: #35d07f;
  }
  .c-val.warn {
    color: #ff9b9b;
  }
  .c-val.ok {
    color: #8ee9b0;
  }
  .c-val.edit {
    width: 100%;
    padding: 0 4px;
    background: #0a1218;
    color: #cfe3f5;
    border: 1px solid #2b3d4f;
    border-radius: 2px;
    font-family: ui-monospace, SFMono-Regular, Menlo, monospace;
    font-size: 11px;
  }
  /*
    下拉必须**左对齐**：值列本身是右对齐（数字列的习惯），但 .c-val 的
    text-align: right 会被 select 继承，连带把展开的选项列表也右对齐——
    选项一多就成了参差不齐的一堆右括号，读起来比英文还累。
  */
  select.c-val.edit {
    text-align: left;
    cursor: pointer;
    padding-right: 2px;
    /*
      值列只有 90px，而「5 · 使用外部航向传感器（4.1+ 已弃用，见 EK3_SRCn_YAW）」
      这类选项很长。Chrome 的下拉弹层宽度跟 select 走，不给最小宽度就会被截成
      「5 · 使用外部…」。编辑态允许它压住右边的单位列几秒——比截断更有用。
    */
    min-width: 200px;
    position: relative;
    z-index: 5;
  }
  select.c-val.edit option {
    text-align: left;
    background: #0a1218;
    color: #cfe3f5;
  }
  .wline {
    padding: 3px 8px;
    font-size: 11px;
    color: #ffb020;
    background: #2a2113;
    border-bottom: 1px solid #4a3a1d;
  }
  .wline .err {
    color: #ff9b9b;
    margin-left: 8px;
  }
  .favinfo {
    padding: 3px 8px;
    font-size: 11px;
    line-height: 1.5;
    color: #8aa4bb;
    background: #0d1822;
    border-bottom: 1px solid #101a24;
  }
  .favinfo.warn {
    color: #ffb020;
    background: #2a2113;
    border-bottom-color: #4a3a1d;
  }

  .c-val {
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    font: inherit;
    font-size: 11px;
    color: #8ea4b5;
    background: none;
    border: none;
    padding: 0;
    text-align: right;
    cursor: not-allowed;
    font-variant-numeric: tabular-nums;
  }
  /*
    窄面板（<640px）：**把单位列去掉**，空间让给说明列。

    为什么砍单位而不是砍说明：单位在详情页还能看到，
    而「Throttle ac...」这种截断说明等于没有信息。
    也不砍参数名——那是用户唯一能拿去搜的东西。
  */
  /*
    窄面板：四列压到两列（参数名 + 值）。
    640px 这档原来还留着「说明」列，但 130px 的说明只能显示六七个字
    （"油门加速度控制器 D 增"就断了）—— 半截说明等于没有，反而把参数名
    挤到 90px，连 ATC_RAT_PIT_FLTD 都显示不全。
    说明改由 title 承载：hover / 长按参数名能看到完整注释。
  */
  @container paramspanel (max-width: 640px) {
    .thead,
    .row {
      grid-template-columns: 18px minmax(0, 1fr) 72px;
      gap: 8px;
    }
    .c-unit,
    .c-human {
      display: none;
    }
  }
  .c-unit {
    color: #4d6373;
    font-size: 11px;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .c-human {
    color: #5d7486;
    font-size: 11px;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .empty {
    padding: 12px;
    color: #4d6373;
  }
  .detail {
    flex: 0 0 34%;
    min-height: 90px;
    display: flex;
    flex-direction: column;
    border-top: 1px solid #1b2a36;
    background: #070d13;
  }
  .dhead {
    display: flex;
    /* 窄面板里 human_name 很长，允许换行而不是把「关闭」按钮挤出去 */
    flex-wrap: wrap;
    gap: 4px 10px;
    align-items: center;
    padding: 3px 6px;
    color: #5d7486;
    font-size: 11px;
    border-bottom: 1px solid #101a24;
  }
  .dhead b {
    color: #79c0ff;
  }
  .dbody {
    flex: 1 1 auto;
    overflow: auto;
    padding: 4px 8px;
    display: flex;
    flex-direction: column;
    gap: 2px;
  }
  .kv {
    display: flex;
    gap: 8px;
    font-size: 11px;
  }
  .kv span {
    color: #4d6373;
    width: 70px;
    flex: 0 0 auto;
  }
  .kv b {
    color: #c9d7e2;
    font-weight: 400;
  }
  .doc {
    margin-top: 4px;
    color: #8ea4b5;
    font-size: 11px;
    line-height: 1.5;
    /* 官方说明里有换行，保留；窄面板里靠 wrap 折行 */
    white-space: pre-wrap;
    word-break: break-word;
  }

  @media (pointer: coarse) and (orientation: landscape) {
    .tools {
      flex-wrap: nowrap;
      white-space: nowrap;
      overflow-x: auto;
    }
    .tools > * {
      flex-shrink: 0;
    }
    .row,
    .thead {
      grid-template-columns: 34px minmax(150px, 1fr) 110px 46px minmax(110px, 1fr);
    }
    @container paramspanel (max-width: 640px) {
      .row,
      .thead {
        grid-template-columns: 34px minmax(0, 1fr) 100px;
      }
    }
    .detail {
      overflow-y: auto;
    }
  }
</style>
