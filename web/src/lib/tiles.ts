/**
 * 瓦片层：URL 模板替换、LRU 缓存、并发上限、失败退避。
 *
 * ---- URL 现在指向本机代理 ----
 *
 * `buildTileUrl` 返回 `/tile/<provider>/<z>/<x>/<y>`，**不再直连上游**。
 * 上游 URL 的拼装（子域、tms 翻转、quadkey）全在 Rust 侧
 * （crates/server/src/tiles.rs），前端只交标准 xyz —— 坐标系只存在一处，
 * 不可能出现「两边各翻一次」这种玄学偏移。
 *
 * 好处是实打实的：同源（没有 CORS）、磁盘缓存（关掉程序也在）、
 * 后端 16 路并发（不受浏览器同域 6 连接限制）、优先级由我们把控。
 *
 * ---- 下载优先级 ----
 *
 * 队列**不是 FIFO**。拖动地图时每帧都会把新出现的瓦片塞进来，而「刚才看过、
 * 现在已经滑出视野」的那些还排在队列里 —— FIFO 的结果就是：用户盯着屏幕中间等，
 * 后台却在老老实实下他已经不看的地方，看起来就是「地图很慢」。
 *
 * 所以每个请求带一个 `priority`（由渲染层按「离屏幕中心的距离 + 是不是当前缩放层」
 * 算好），pump 时永远挑最小的那个先发。另外两条兜底：
 *   * 排队太久没被再要过的（视野早已移走）直接丢弃，不再下载；
 *   * 队列有上限，超了丢最差的那条，不让过时的请求堆积。
 *
 * 三条纪律：
 *   1. **URL 一律来自 provider.urlTemplate**（data/providers.yaml），这里不出现任何硬编码域名。
 *   2. **不设 img.crossOrigin**：我们只 drawImage 绘制，从不读像素（没有 getImageData），
 *      所以不需要 CORS。反过来设了 crossOrigin='anonymous' 而瓦片服务器没给 CORS 头，
 *      图片会直接加载失败——那才是真的白屏。将来若要做"点选地物"读像素，再单独处理。
 *   3. 并发有上限：浏览器对同一域名约 6 条连接，几十张瓦片同时请求会把关键请求（比如 /ws）挤后。
 */

import type { Provider } from './providers';
// 带 .ts 后缀：`node --test` 直接跑本文件的单测时，Node 的 ESM 解析器不会
// 自动补扩展名（Vite 会，所以两种宿主对同一行代码的要求不一样）。tsconfig 已开
// allowImportingTsExtensions，两边都认。
import { TILE_SIZE } from './geo.ts';

export type TileState = 'loading' | 'ready' | 'error';

export interface TileEntry {
  /** 已就绪的图片；loading/error 时为 null */
  img: HTMLImageElement | null;
  state: TileState;
  url: string;
  /** 失败次数，用于退避 */
  attempts: number;
  /** 下一次允许重试的时间戳（performance.now 口径） */
  retryAt: number;
  /** LRU 时间戳 */
  lastUsed: number;
  /**
   * 这条请求此刻在不在下载队列里。
   *
   * 必须有：`state === 'loading'` 并不代表真的有人在为它干活 —— 队列满时它可能
   * 被挤掉了、排队超时被丢掉了。区分「排队中 / 下载中 / 谁也没管」只能靠这两个标记，
   * 缺了就会出现**永久灰块**：状态停在 loading，而没有任何人在重试。
   */
  queued: boolean;
  /** 是否正在发 img 请求（已出队、未完成） */
  inFlight: boolean;
  /** 入队时刻（performance.now），用于判断排队是不是排太久了 */
  queuedAt: number;
  /** 上次入队时的优先级：失败重试时沿用，免得所有重试都挤成最高优先级 */
  lastPri: number;
}

export interface TileStats {
  ready: number;
  pending: number;
  failed: number;
  cached: number;
  /** 累计发出的请求数（含重试）——用来判断是不是在疯狂重试 */
  requests: number;
}

/**
 * 本地代理路径。
 *
 * **不再在这里拼上游 URL**：子域 `{1-4}`、tms 的 y 翻转、必应的 quadkey 全部挪到
 * Rust 侧（crates/server/src/tiles.rs）。前端只交标准 xyz，坐标系差异只存在一处。
 */
function localTileUrl(providerId: string, z: number, x: number, y: number): string {
  return '/tile/' + encodeURIComponent(providerId) + '/' + z + '/' + x + '/' + y;
}

/** 同一 (z,x,y) 的两张图：底图与叠加层 */
export type TileLayer = 'base' | 'overlay';

export function buildTileUrl(provider: Provider, z: number, x: number, y: number): string {
  return localTileUrl(provider.id, z, x, y);
}

/** 混合图的叠加层地址。没有 overlayTemplate 时返回 null。 */
export function buildOverlayUrl(provider: Provider, z: number, x: number, y: number): string | null {
  if (!provider.overlayTemplate) return null;
  return localTileUrl(provider.id, z, x, y) + '?ov=1';
}

/** 排队超过这个时间就算过时（滑出视野了）。10 秒足够覆盖慢网下的一轮下载。 */
const STALE_MS = 10000;

/** 单张瓦片的加载超时。超过就当失败，让出并发槽。 */
const LOAD_TIMEOUT_MS = 12000;

interface PendingJob {
  key: string;
  url: string;
  entry: TileEntry;
  /** 越小越先下。渲染层按距屏幕中心的距离给，父层（上一缩放的底图）会加罚分 */
  priority: number;
}

export interface TileCacheOptions {
  /** LRU 容量。一屏 4×5=20 张，留 768 足够容纳多层平移的历史 */
  maxEntries?: number;
  /**
   * 并发上限。
   *
   * 瓦片现在全部来自**同一个源**（本机 /tile/），浏览器的 http/1.1 同源上限就是 6，
   * 设更大也只是在浏览器队列里排队。真正的并发下载在 Rust 侧（16 路），
   * 这里只管「同时在等的 img 数量」。
   */
  maxConcurrent?: number;
  /** 失败重试次数 */
  maxAttempts?: number;
  /** 队列上限：超了丢优先级最差的那条 */
  maxQueue?: number;
}

/**
 * 瓦片缓存。用 Map 的插入顺序做 LRU（命中时 delete + set 刷新顺序）。
 * 加载是异步的：get() 返回 undefined 表示"还没好，已排队"，渲染层这一帧跳过即可，
 * 下一帧再取。不要在渲染循环里 await。
 */
export class TileCache {
  private readonly entries = new Map<string, TileEntry>();
  private readonly queue: PendingJob[] = [];
  private readonly maxEntries: number;
  private readonly maxConcurrent: number;
  private readonly maxAttempts: number;
  private inflight = 0;
  private clock = 0;
  private reqCount = 0;
  private disposed = false;

  private readonly maxQueue: number;
  /** 预取缓冲：[x,y,pri, x,y,pri, ...]，每帧由渲染层填 */
  private pfBuf: number[] = [];
  private pfProvider = '';
  private pfZ = -1;
  private pfAt = 0;
  /** 排队里被重新请求过的次数计数：用来判断某条请求是不是已经「过时」 */
  private staleTicks = 0;

  constructor(opts: TileCacheOptions = {}) {
    this.maxEntries = opts.maxEntries ?? 768;
    this.maxConcurrent = opts.maxConcurrent ?? 6;
    this.maxAttempts = opts.maxAttempts ?? 3;
    this.maxQueue = opts.maxQueue ?? 96;
  }

  private keyOf(provider: Provider, z: number, x: number, y: number, layer: TileLayer): string {
    // layer 进 key：混合图里底图与叠加层是同一个 (z,x,y) 的两张不同图片，
    // 不区分的话两者会互相顶掉。
    return provider.id + '/' + layer + '/' + z + '/' + x + '/' + y;
  }

  /**
   * 取一张瓦片。
   * @returns 已就绪的条目；未命中或仍在加载时返回 undefined（同时会在内部排队）
   */
  get(
    provider: Provider,
    z: number,
    x: number,
    y: number,
    layer: TileLayer = 'base',
    priority = 64
  ): TileEntry | undefined {
    const key = this.keyOf(provider, z, x, y, layer);
    this.clock++;
    let e = this.entries.get(key);

    if (e !== undefined) {
      e.lastUsed = this.clock;
      // 命中刷新 LRU 顺序
      this.entries.delete(key);
      this.entries.set(key, e);
      if (e.state === 'ready') return e;
      if (e.state === 'loading' && !e.queued && !e.inFlight) {
        // 孤儿：状态说在加载，但既不在队列里也没在下载 —— 说明它曾被丢弃
        // （队列满 / 排队超时）。这里立刻重新排队，否则就是**永久灰块**：
        // 每次 get 都只是因为 state==='loading' 返回 undefined，永远不会有人再试。
        this.enqueue({ key, url: e.url, entry: e, priority });
      }
      return undefined;
    }

    if (this.entries.size >= this.maxEntries) this.evictOne();

    const url =
      layer === 'overlay'
        ? (buildOverlayUrl(provider, z, x, y) ?? buildTileUrl(provider, z, x, y))
        : buildTileUrl(provider, z, x, y);
    e = {
      img: null,
      state: 'loading',
      url,
      attempts: 0,
      retryAt: 0,
      lastUsed: this.clock,
      queued: false,
      inFlight: false,
      queuedAt: 0,
      lastPri: priority
    };
    this.entries.set(key, e);
    this.enqueue({ key, url, entry: e, priority });
    this.pump();
    return undefined;
  }

  /**
   * 只查已就绪的瓦片，**不入队、不触发下载**。
   *
   * 给「父层兜底」用：当前层这一格还没好时，退到 z-1 / z-2 拿一张已经解码好的
   * 图放大铺上去。走 get() 不行 —— 那会把父层也塞进下载队列，拖动时凭空多出
   * 一堆请求。
   */
  peek(provider: Provider, z: number, x: number, y: number, layer: TileLayer = 'base'): HTMLImageElement | null {
    if (z < 0) return null;
    const e = this.entries.get(this.keyOf(provider, z, x, y, layer));
    if (e === undefined || e.state !== 'ready' || e.img === null) return null;
    // 刷一下 LRU 时间戳：这张正在被当底图用，别刚画完就被淘汰
    e.lastUsed = ++this.clock;
    return e.img;
  }

  /**
   * 入队。队列满了就挤掉**优先级最差**的那条 ——
   * 而不是丢新来的：新来的往往正是用户现在看的地方。
   */
  private enqueue(job: PendingJob): void {
    if (this.queue.length >= this.maxQueue) {
      let worst = 0;
      for (let i = 1; i < this.queue.length; i++) {
        if (this.queue[i]!.priority > this.queue[worst]!.priority) worst = i;
      }
      const victim = this.queue[worst]!;
      if (victim.priority <= job.priority) {
        // 连新来的都比队里最差的还差：不排它。
        // **但必须把条目从 entries 里删掉** —— 留着就是一个永远 loading 的灰块。
        this.drop(victim.key);
        this.drop(job.key);
        return;
      }
      this.queue.splice(worst, 1);
      this.drop(victim.key);
    }
    job.entry.queued = true;
    job.entry.queuedAt = performance.now();
    job.entry.lastPri = job.priority;
    this.queue.push(job);
  }

  /**
   * 彻底放弃一张瓦片：从缓存表里删掉。
   *
   * **不能只从队列里摘掉**。条目留着的话 `state` 还是 `loading`，而 `get()` 见到
   * `loading` 就返回 undefined —— 于是这块地方永远画不出来，也没有任何人在重试。
   * 删掉之后，下一次 `get()` 会当成全新瓦片重新入队。
   */
  baseFailed(provider: Provider, z: number, x: number, y: number): boolean {
    return this.entries.get(this.keyOf(provider, z, x, y, 'base'))?.state === 'error';
  }

  retryFailed(): void {
    for (const [key, entry] of this.entries) {
      if (entry.state === 'error') this.drop(key);
    }
  }

  private drop(key: string): void {
    this.entries.delete(key);
  }

  /**
   * 把「当前视野内的瓦片 + 优先级」交给后端，让它在本地并发下载。
   *
   * 为什么不在前端直接排：前端一次只能挂 6 个 img（同源限制），
   * 真正能把 40 张瓦片并行抓下来的是 Rust 侧那 16 路。前端能做的就是**告诉它先抓哪几张**。
   *
   * 节流 400 ms：一帧一次的话，拖动时每秒会发 60 个 POST，全被后端丢掉。
   */
  requestPrefetch(providerId: string, z: number, tiles: number[]): void {
    this.pfProvider = providerId;
    this.pfZ = z;
    this.pfBuf = tiles;
    const now = performance.now();
    if (now - this.pfAt < 400) return;
    this.pfAt = now;
    this.sendPrefetch();
  }

  private sendPrefetch(): void {
    if (this.disposed || this.pfBuf.length === 0) return;
    const n = Math.min(this.pfBuf.length / 3, 128);
    const list: number[][] = [];
    for (let i = 0; i < n; i++) {
      list.push([this.pfBuf[i * 3]!, this.pfBuf[i * 3 + 1]!, this.pfBuf[i * 3 + 2]!]);
    }
    void fetch('/tiles/prefetch', {
      method: 'POST',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify({ provider: this.pfProvider, z: this.pfZ, tiles: list })
    }).catch(() => undefined);
  }

  /** 处理到期可以重试的失败瓦片（渲染循环里每帧调一次，很便宜） */
  tick(now: number): void {
    if (this.queue.length === 0 && this.inflight >= this.maxConcurrent) return;
    if (this.queue.length > 0) this.pump();
    // 退避重试：只扫错误条目，数量通常个位数
    if (this.clock % 30 === 0) {
      // 收集要删的键，循环结束后再删（边遍历边删 Map 是未定义行为）
      const stale: string[] = [];
      for (const [key, e] of this.entries) {
        if (e.state !== 'error' || e.retryAt === 0 || now < e.retryAt) continue;
        if (e.attempts >= this.maxAttempts) {
          // 重试用尽：**删掉条目**，而不是留一个永远画不出来的 error。
          // 留着的话它长期占着一个 LRU 位置，而且再也不会被重试；
          // 删掉之后下次滑回视野就是一次全新的尝试（后端缓存这时候多半已经好了）。
          stale.push(key);
          continue;
        }
        e.state = 'loading';
        e.retryAt = 0;
        // 沿用原来的优先级：重试不该插到屏幕正中间的瓦片前面
        this.enqueue({ key, url: e.url, entry: e, priority: e.lastPri });
      }
      for (const key of stale) this.drop(key);
    }
  }

  private evictOne(): void {
    // Map 的第一个就是最久没用的
    const first = this.entries.keys().next();
    if (first.done) return;
    const e = this.entries.get(first.value);
    if (e && e.state === 'loading') {
      // 正在下载的先不淘汰，淘汰第二老的，避免把队列搞乱
      let i = 0;
      for (const k of this.entries.keys()) {
        if (i++ === 1) {
          this.entries.delete(k);
          return;
        }
      }
      return;
    }
    this.entries.delete(first.value);
  }

  /**
   * 发请求。**每次挑优先级最小的那条**，不是 FIFO。
   *
   * 丢弃判据：这条请求入队后，渲染层又调用了 `get()` 超过 `staleTicks` 次，
   * 说明视野已经换了好几屏，它大概率早就不在屏幕上了 —— 下它纯属浪费带宽。
   */
  private pump(): void {
    if (this.disposed) return;
    const now = performance.now();
    while (this.inflight < this.maxConcurrent && this.queue.length > 0) {
      let best = 0;
      for (let i = 1; i < this.queue.length; i++) {
        if (this.queue[i]!.priority < this.queue[best]!.priority) best = i;
      }
      const job = this.queue.splice(best, 1)[0]!;
      job.entry.queued = false;
      if (job.entry.state !== 'loading') continue;
      // 排队超过 STALE_MS = 早就滑出视野了，别再占用并发槽。
      //
      // 判据必须是**时间**而不是「get 调用次数」：一屏 30 张 × 60 fps = 1800 次/秒，
      // 原来那个 600 次的阈值实际只有 0.33 秒，正常排队都会被误杀。
      if (now - job.entry.queuedAt > STALE_MS) {
        this.drop(job.key);
        continue;
      }
      this.load(job);
    }
  }

  private load(job: PendingJob): void {
    // 条目可能已被 LRU 淘汰（容量满时淘汰的是没在下载的那批，但队列里可能还挂着它）。
    // 继续下就是白下一张——等它回到视野会重新建条目。
    if (!this.entries.has(job.key)) return;
    this.inflight++;
    this.reqCount++;
    job.entry.inFlight = true;
    const img = new Image();
    img.decoding = 'async';
    // 现在瓦片来自本机代理（同源），不需要 crossOrigin；设了反而多一次 CORS 预检
    let settled = false;
    const done = (ok: boolean) => {
      if (settled) return;
      settled = true;
      this.inflight--;
      job.entry.inFlight = false;
      if (ok) {
        job.entry.img = img;
        job.entry.state = 'ready';
      } else {
        job.entry.attempts++;
        job.entry.state = 'error';
        // 指数退避：400ms、800ms、1600ms
        job.entry.retryAt = performance.now() + 400 * 2 ** (job.entry.attempts - 1);
      }
      this.pump();
    };
    // **onload 只代表字节到了，不代表能画**：PNG 解码是另一步。
    // 直接 done(true) 的话，第一次 drawImage 会就地同步解码（一张 256×256 约几毫秒，
    // 一屏 30 张就是几十毫秒的掉帧）。先 decode 再 ready，把这段成本挪到帧外。
    img.onload = () => {
      const dec = img.decode?.();
      if (dec === undefined) {
        done(true);
        return;
      }
      void dec.then(
        () => done(true),
        // 解码失败也当加载失败：交给退避重试，别让它卡在 loading
        () => done(false)
      );
    };
    img.onerror = () => done(false);
    // 超时兜底：后端上游慢时一张图可以挂十几秒，一直占着并发槽（只有 6 个），
    // 后面排队的瓦片全被拖住 —— 表现就是「有的地方一直不加载」。
    window.setTimeout(() => {
      if (!settled) done(false);
    }, LOAD_TIMEOUT_MS);
    img.src = job.url;
  }

  get stats(): TileStats & { queue: number; inflight: number } {
    let ready = 0;
    let pending = 0;
    let failed = 0;
    for (const e of this.entries.values()) {
      if (e.state === 'ready') ready++;
      else if (e.state === 'loading') pending++;
      else failed++;
    }
    return {
      ready,
      pending,
      failed,
      cached: this.entries.size,
      requests: this.reqCount,
      queue: this.queue.length,
      inflight: this.inflight
    };
  }

  dispose(): void {
    this.disposed = true;
    this.pfBuf = [];
    this.queue.length = 0;
    for (const e of this.entries.values()) {
      if (e.img) e.img.onload = e.img.onerror = null;
    }
    this.entries.clear();
  }
}

export { TILE_SIZE };
