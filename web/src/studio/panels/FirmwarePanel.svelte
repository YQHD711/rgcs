<script lang="ts">
  /**
   * 固件刷写面板（proto/firmware.md）。
   *
   * ## 这个面板为什么这么「啰嗦」
   *
   * 刷固件是**少数几个会把硬件弄成砖的操作**。所以：
   *  1. 来源必须明确（官方索引 / URL / 本机文件），不猜；
   *  2. 端口、board_id、是否强制，全部显式展示给用户看；
   *  3. 「开始刷写」前面必须勾确认 —— 不是为了拦人，是为了让人慢一秒看清 board_id。
   *
   * ## 数据通路
   *
   * 动作走 REST（`firmwareFeed`），进度走 WS（`firmware.progress`）。
   * 面板用 150 ms 轮询把 `fwState` 快照到本地 `$state` —— 与 ActionsPanel 同一套做法：
   * 高频数据不进响应式状态，但这里频率是 6–7 Hz，成本可忽略。
   */
  import { onMount } from 'svelte';
  import { currentVehicleInfo } from '../../lib/vehicleInfo';
  import DfuPanel from './DfuPanel.svelte';
  import InlineMd from '../InlineMd.svelte';
  import { currentLocale, t } from '../../lib/i18n/lang.svelte';
  import type { MessageKey, MessageParams } from '../../lib/i18n/translate';
  import {
    cancel,
    identifyBoard,
    fwState,
    loadManifest,
    loadPx4,
    manifestCache,
    px4Cache,
    refresh,
    refreshManifest,
    stageText,
    startDownload,
    startFlash,
    upload
  } from '../firmwareFeed';

  type Source = 'index' | 'px4' | 'url' | 'file';

  /** 存 key + 参数（或原样错误）而不是译文：切换语言时模板可即时更新。 */
  type UiMsg = { key: MessageKey; params?: MessageParams } | { raw: string };
  function msgText(m: UiMsg | null): string {
    if (m === null) return '';
    return 'raw' in m ? m.raw : t(m.key, m.params);
  }

  let src = $state<Source>('index');
  let vehicle = $state('Copter');
  let platform = $state('');
  let q = $state('');
  let urlText = $state('');
  let filePath = $state('');
  let busyUpload = $state(false);
  let msg = $state<UiMsg | null>(null);
  let confirmed = $state(false);
  let force = $state(false);
  let fullErase = $state(false);
  let restoreLink = $state(true);
  // 默认勾上：飞控在正常运行时不发这条命令，就得手动按 BOOT 键
  let rebootToBl = $state(true);
  let port = $state('');
  let baud = $state(115200);
  let boardIdText = $state('');
  /** 只读识别（刷写通道自检）的状态 */
  let identBusy = $state(false);
  let identMsg = $state<UiMsg | null>(null);
  let identBad = $state(false);

  /** fwState 的快照（普通对象 → $state，供模板响应） */
  let s = $state({ ...fwState });
  /**
   * 飞控身份的本地快照。
   *
   * `currentVehicleInfo()` 是个**普通对象**（和 paramsFeed 同一套约定：低频、面板自己轮询），
   * 直接在 $derived 里读它只会拿到首帧那一刻的值 —— 那时心跳还没到，永远是 null，
   * 而且之后也不会更新。所以跟 fwState 一样，在 150 ms 的定时器里取一次。
   */
  let boardInfo = $state(currentVehicleInfo());
  let vehicles = $state<string[]>([]);
  let platforms = $state<string[]>([]);
  let entries = $state([...manifestCache.entries]);
  /** PX4 官方版本（与 ArduPilot 索引并列的第二个官方源） */
  let px4Versions = $state([...px4Cache.versions]);
  let px4Board = $state(px4Cache.boardName);
  let px4Err = $state(px4Cache.error);
  let px4Sel = $state('');

  onMount(() => {
    void refresh();
    void loadPx4();
    void loadManifest(vehicle);
    const timer = window.setInterval(() => {
      s = { ...fwState };
      boardInfo = currentVehicleInfo();
      vehicles = [...manifestCache.vehicles];
      platforms = [...manifestCache.platforms];
      entries = [...manifestCache.entries];
      px4Versions = [...px4Cache.versions];
      px4Board = px4Cache.boardName;
      px4Err = px4Cache.error;
      // 端口默认选第一个（多半就是飞控的 USB CDC）
      if (port === '' && s.ports.length > 0) {
        const usb = s.ports.find((p) => p.kind === 'usb');
        port = usb !== undefined ? usb.name : s.ports[0]!.name;
      }
    }, 150);
    return () => window.clearInterval(timer);
  });

  const busy = $derived(s.busy);
  /**
   * 当前链路是不是网络链路（udp / tcp）。
   *
   * 手机 USB 直连飞控时也是 true —— UsbSerialBridge 把 USB 字节搬进
   * 127.0.0.1:14550，所以 gcsd 看到的就是 udpin。这个判断只用来把
   * "刷不了"的原因讲清楚，不改变任何连接行为。
   */
  const netLink = $derived(/^(udp|tcp)/i.test(s.linkEndpoint));

  /**
   * **自动检测板子**。
   *
   * ArduPilot：AP_BoardConfig 把 board_version 填成 (BOARD_ID << 16) | BOARD_REV，
   * 而 BOARD_ID 正是 bootloader 的 GET_DEVICE 返回、APJ 元数据里也写着的那一个数 ——
   * 三者同一个值，所以**不用碰串口**就能知道该配哪一份固件，直接自动匹配索引。
   *
   * PX4：运行时拿不到 board_id（它只存在于 bootloader 的 GET_DEVICE 里），
   * AUTOPILOT_VERSION 只给 board_version 与 USB VID:PID。这里如实显示这两个数，
   * **不猜板名** —— 猜错了就是刷错板，代价比多看一眼大得多。
   */
  const detectedBoard = $derived.by(() => {
    const v = boardInfo;
    if (v === null) return null;
    if (v.autopilot === 3) {
      const id = (v.board_version >>> 16) & 0xffff;
      if (id <= 0) return null;
      return { kind: 'ap' as const, boardId: id as number | null, text: 'board_id ' + id };
    }
    if (v.vendor_id > 0 || v.product_id > 0) {
      return {
        kind: 'px4' as const,
        boardId: null as number | null,
        text: 'USB ' + v.vendor_id + ':' + v.product_id + ' · board_version ' + v.board_version
      };
    }
    return null;
  });

  /** 索引里与检测到的 board_id 对得上的那一条（优先 latest） */
  const detectedEntry = $derived(
    detectedBoard === null || detectedBoard.boardId === null
      ? null
      : (entries.find((e) => e.board_id === detectedBoard.boardId && e.latest) ??
          entries.find((e) => e.board_id === detectedBoard.boardId) ??
          null)
  );
  // 上面 const 与模板里的 s.* 混用：busy 只取一次，避免模板里写 s.busy 两遍
  const canStart = $derived(
    !busy && confirmed && s.filePath !== '' && (port !== '' || s.linkEndpoint.startsWith('serial:'))
  );

  function pickVehicle(v: string): void {
    vehicle = v;
    platform = '';
    void loadManifest(v);
  }

  function pickPlatform(p: string): void {
    platform = p;
    void loadManifest(vehicle, p);
  }

  function search(): void {
    void loadManifest('', '', q);
  }

  async function downloadUrl(u: string): Promise<void> {
    msg = null;
    const err = await startDownload(u);
    if (err !== '') msg = { raw: err };
    else msg = { key: 'full.full-big-c.firmware.msg.startedDownload' };
  }

  async function onFile(ev: Event): Promise<void> {
    const input = ev.currentTarget as HTMLInputElement;
    const f = input.files?.[0];
    if (f === undefined) return;
    busyUpload = true;
    msg = { key: 'full.full-big-c.firmware.msg.uploading', params: { kb: (f.size / 1024).toFixed(0) } };
    const r = await upload(f);
    busyUpload = false;
    if (r.error !== '') {
      msg = { key: 'full.full-big-c.firmware.msg.uploadFailed', params: { error: r.error } };
      return;
    }
    filePath = r.path;
    fwState.filePath = r.path;
    msg = { key: 'full.full-big-c.firmware.msg.uploaded', params: { path: r.path } };
  }

  /**
   * 只读识别：让后端通过所选端口跟 bootloader 握手（GET_SYNC + GET_DEVICE）。
   *
   * 它不是随手点一下这么轻：独占通道建立后 MAVLink 会断（USB 端点被这条连接占住），
   * 而且飞控必须**已经在 bootloader 里**，否则会读满 10 秒的 MAVLink 垃圾再超时。
   * 所以按钮的提示里要写清这两点。
   */
  async function identify(): Promise<void> {
    const p = port !== '' ? port : (s.ports[0]?.name ?? '');
    if (p === '') {
      identMsg = { key: 'full.full-big-c.firmware.ident.noPort' };
      identBad = true;
      return;
    }
    identBusy = true;
    identMsg = { key: 'full.full-big-c.firmware.ident.waiting' };
    identBad = false;
    const r = await identifyBoard(p, baud);
    identBusy = false;
    if (r.ok && r.info !== null) {
      identMsg = {
        key: 'full.full-big-c.firmware.ident.online',
        params: {
          board: r.info.board_id,
          rev: r.info.board_rev,
          kb: Math.round(r.info.flash_size / 1024)
        }
      };
      identBad = false;
    } else {
      identMsg = r.error !== '' ? { raw: r.error } : { key: 'full.full-big-c.firmware.ident.failed' };
      identBad = true;
    }
  }

  async function doFlash(): Promise<void> {
    const file = filePath !== '' ? filePath : s.filePath;
    if (file === '') {
      msg = { key: 'full.full-big-c.firmware.msg.noFirmware' };
      return;
    }
    const bid = boardIdText.trim() === '' ? null : Number(boardIdText.trim());
    if (bid !== null && (!Number.isFinite(bid) || bid <= 0)) {
      msg = { key: 'full.full-big-c.firmware.msg.boardIdPositive' };
      return;
    }
    msg = null;
    confirmed = false;
    const err = await startFlash({
      port,
      baud,
      file,
      boardId: bid,
      force,
      fullErase,
      restoreLink,
      rebootToBootloader: rebootToBl
    });
    msg = err === '' ? { key: 'full.full-big-c.firmware.msg.flashStarted' } : { raw: err };
  }

  function chosenEntry(): {
    url: string;
    platform: string;
    version: string;
    boardId: number;
  } | null {
    const e = entries.find((x) => x.platform === platform && x.latest);
    if (e === undefined) return null;
    return { url: e.url, platform: e.platform, version: e.version, boardId: e.board_id };
  }
</script>

<div class="fw">
  <div class="hdr">
    <span class="stage">{stageText(s.stage, currentLocale())}</span>
    {#if s.busy}<span class="spin">●</span>{/if}
    <span class="grow"></span>
    <span class="link">
      {#if s.linkEndpoint === ''}
        {t('full.full-big-c.firmware.link.notConnected')}
      {:else}
        {s.linkPhase} · {s.linkEndpoint}
      {/if}
    </span>
  </div>

  <div
    class="bar"
    role="progressbar"
    aria-valuenow={Math.round(s.progress * 100)}
    aria-valuemin="0"
    aria-valuemax="100"
  >
    <div class="fill" style:width={Math.round(s.progress * 100) + '%'}></div>
  </div>
  <div class="detail">
    {#if s.detail !== ''}{s.detail}{:else}—{/if}
  </div>

  <!-- ---- 来源 ---- -->
  <div class="tabs">
    <button class="tb" class:on={src === 'index'} onclick={() => (src = 'index')}>
      {t('full.full-big-c.firmware.tab.index')}
    </button>
    <button class="tb" class:on={src === 'px4'} onclick={() => (src = 'px4')}>
      {t('full.full-big-c.firmware.tab.px4')}
    </button>
    <button class="tb" class:on={src === 'url'} onclick={() => (src = 'url')}>URL</button>
    <button class="tb" class:on={src === 'file'} onclick={() => (src = 'file')}>
      {t('full.full-big-c.firmware.tab.file')}
    </button>
  </div>

  {#if src === 'index'}
    <div class="row">
      <select value={vehicle} onchange={(e) => pickVehicle((e.currentTarget as HTMLSelectElement).value)}>
        <!-- 去重：key 直接是型号名，manifest 里出现同名两项就会触发
             each_key_duplicate，整块面板停止更新（表现为"选了型号没反应"） -->
        {#each [...new Set(vehicles.length > 0 ? vehicles : ['Copter', 'Plane', 'Rover', 'Sub'])] as v (v)}
          <option value={v}>{v}</option>
        {/each}
      </select>
      <select value={platform} onchange={(e) => pickPlatform((e.currentTarget as HTMLSelectElement).value)}>
        <option value="">{t('full.full-big-c.firmware.select.platform')}</option>
        {#each [...new Set(platforms)] as p (p)}
          <option value={p}>{p}</option>
        {/each}
      </select>
      <button onclick={() => void downloadUrl(chosenEntry()?.url ?? '')} disabled={chosenEntry() === null || busy}>
        {t('full.full-big-c.firmware.btn.download')}
      </button>
    </div>
    <div class="row">
      <input
        placeholder={t('full.full-big-c.firmware.ph.search')}
        bind:value={q}
        onkeydown={(e) => e.key === 'Enter' && search()}
      />
      <button onclick={search} disabled={busy}>{t('full.full-big-c.firmware.btn.search')}</button>
      <button onclick={() => void refreshManifest()} disabled={busy}>
        {t('full.full-big-c.firmware.btn.refreshIndex')}
      </button>
    </div>
    <div class="hint">
      {#if s.manifestLoaded}
        {t('full.full-big-c.firmware.index.ready', { n: s.manifestEntries, url: s.manifestUrl })}
      {:else}
        {t('full.full-big-c.firmware.index.none')}
      {/if}
    </div>
  {:else if src === 'px4'}
    <div class="row">
      <select bind:value={px4Sel} disabled={busy}>
        <option value="">{t('full.full-big-c.firmware.select.px4Version')}</option>
        {#each px4Versions as v (v.url)}
          <option value={v.url}>
            {v.channel} · {v.tag} · {v.published} · {(v.size / 1048576).toFixed(2)} MB
          </option>
        {/each}
      </select>
      <button onclick={() => void downloadUrl(px4Sel)} disabled={px4Sel === '' || busy}>
        {t('full.full-big-c.firmware.btn.download')}
      </button>
    </div>
    <div class="hint">
      {#if px4Err !== ''}
        <span class="bad">{px4Err}</span>
      {:else if px4Versions.length === 0}
        {t('full.full-big-c.firmware.px4.loading')}
      {:else}
        {t('full.full-big-c.firmware.px4.boardPrefix')}<b>{px4Board}</b>{t('full.full-big-c.firmware.px4.boardSuffix', {
          n: px4Versions.length
        })}
      {/if}
    </div>
    {#if boardInfo !== null && boardInfo.autopilot === 3}
      <div class="warn">
        <b>{t('full.full-big-c.firmware.cross.title')}</b>
        {t('full.full-big-c.firmware.cross.body')}
      </div>
    {/if}
  {:else if src === 'url'}
    <div class="row">
      <input placeholder="https://…/Copter.apj" bind:value={urlText} />
      <button onclick={() => void downloadUrl(urlText.trim())} disabled={busy || urlText.trim() === ''}>
        {t('full.full-big-c.firmware.btn.download')}
      </button>
    </div>
    <div class="hint">{t('full.full-big-c.firmware.url.hint')}</div>
  {:else}
    <div class="row">
      <input type="file" accept=".apj,.px4,.bin,.hex" onchange={onFile} disabled={busyUpload} />
    </div>
    <div class="hint">{t('full.full-big-c.firmware.file.hint')}</div>
  {/if}

  <!-- ---- 板子检测 ---- -->
  {#if detectedBoard !== null}
    <div class="detected">
      <b>{t('full.full-big-c.firmware.detected.title')}</b>
      {#if detectedEntry !== null}
        <span class="dname">{detectedEntry.label || detectedEntry.platform} · {detectedEntry.version}</span>
        <span class="did">{detectedBoard.text}</span>
        <button
          class="tb"
          disabled={busy}
          title={t('full.full-big-c.firmware.detected.useTitle')}
          onclick={() => void downloadUrl(detectedEntry.url)}
        >
          {t('full.full-big-c.firmware.detected.use')}
        </button>
      {:else}
        <span class="dname bad">{detectedBoard.text}</span>
        <span class="did">
          {detectedBoard.kind === 'px4'
            ? t('full.full-big-c.firmware.detected.px4Hint')
            : t('full.full-big-c.firmware.detected.notFound')}
        </span>
      {/if}
    </div>
  {/if}

  <!-- ---- 固件 ---- -->
  <div class="file">
    {#if s.filePath !== ''}
      <span class="ok">✔</span>
      <span class="path" title={s.filePath}>{s.filePath}</span>
      <span class="dim">
        {(s.downloadedBytes / 1024).toFixed(0)} KB
        {#if s.downloadedFromCache}{t('full.full-big-c.firmware.file.cached')}{/if}
        {#if s.downloadedSource !== ''}· {s.downloadedSource}{/if}
      </span>
    {:else}
      <span class="dim">{t('full.full-big-c.firmware.file.none')}</span>
    {/if}
  </div>

  {#if s.ports.some((p) => p.name.startsWith('tcp:'))}
    <div class="hint">
      <b>{t('full.full-big-c.firmware.phone.title')}</b>
      <InlineMd text={t('full.full-big-c.firmware.phone.body')} />
    </div>
  {/if}

  <!-- ---- 刷写通道自检（只读） ---- -->
  <div class="row">
    <button
      class="tb"
      disabled={busy || identBusy || port === ''}
      title={t('full.full-big-c.firmware.ident.title')}
      onclick={() => void identify()}
    >
      {identBusy ? t('full.full-big-c.firmware.ident.busy') : t('full.full-big-c.firmware.btn.detect')}
    </button>
    {#if identMsg !== null}<span class="iinfo" class:bad={identBad}>
        {msgText(identMsg)}
      </span>{/if}
  </div>

  <!-- ---- 刷写 ---- -->
  <div class="row">
    <select bind:value={port} disabled={busy}>
      {#if s.ports.length === 0}
        <option value="">{t('full.full-big-c.firmware.select.noPort')}</option>
      {/if}
      <!-- 串口名同样可能重复（Android 的 USB 桥会同时报"设备名"和"usb"），
           重复的 key 会让整块固件面板停在上一帧，刷写按钮就永远点不动 -->
      {#each s.ports.filter((p, i, arr) => arr.findIndex((q) => q.name === p.name) === i) as p (p.name)}
        <option value={p.name}>{p.name}{p.desc !== '' ? ' · ' + p.desc : ''}</option>
      {/each}
    </select>
    <input class="baud" bind:value={baud} disabled={busy} title={t('full.full-big-c.firmware.baud.title')} />
    <input
      class="bid"
      placeholder={detectedBoard?.boardId != null
        ? t('full.full-big-c.firmware.boardId.detected', { id: detectedBoard.boardId })
        : 'board_id'}
      bind:value={boardIdText}
      disabled={busy}
      title={t('full.full-big-c.firmware.boardId.title')}
    />
  </div>

  <div class="opts">
    <label>
      <input type="checkbox" bind:checked={force} disabled={busy} />
      {t('full.full-big-c.firmware.opt.force')}
    </label>
    <label>
      <input type="checkbox" bind:checked={fullErase} disabled={busy} />
      {t('full.full-big-c.firmware.opt.fullErase')}
    </label>
    <label>
      <input type="checkbox" bind:checked={rebootToBl} disabled={busy} />
      {t('full.full-big-c.firmware.opt.rebootToBl')}
    </label>
    <label>
      <input type="checkbox" bind:checked={restoreLink} disabled={busy} />
      {t('full.full-big-c.firmware.opt.restoreLink')}
    </label>
  </div>

  <div class="warn">
    {t('full.full-big-c.firmware.warn.erase.pre')}<b>{t('full.full-big-c.firmware.warn.erase.strong')}</b>{t(
      'full.full-big-c.firmware.warn.erase.post'
    )}
  </div>
  <label class="confirm">
    <input type="checkbox" bind:checked={confirmed} disabled={busy} />
    {t('full.full-big-c.firmware.confirm.label')}
  </label>

  <div class="row">
    <button
      class="big ok"
      onclick={doFlash}
      disabled={!canStart}
      title={netLink && s.ports.length === 0
        ? t('full.full-big-c.firmware.start.networkTitle', { endpoint: s.linkEndpoint })
        : t('full.full-big-c.firmware.start.title')}
    >
      {t('full.full-big-c.firmware.btn.start')}
    </button>
    <button class="big warn" onclick={() => void cancel()} disabled={!busy}>
      {t('full.full-big-c.firmware.btn.cancel')}
    </button>
  </div>

  {#if msg !== null}<div class="note">{msgText(msg)}</div>{/if}
  {#if s.resultOk !== null}
    <div class="note" class:bad={!s.resultOk}>{s.resultText}</div>
  {/if}
  {#if s.ports.length === 0}
    {#if netLink}
      <!--
        这条不是"USB 没插好"，而是**结构上没有串口**：
        Android 没有 /dev/tty，USB 由 UsbManager 读出来之后转成本地 UDP 桥给 gcsd，
        所以 gcsd 眼里永远是一条网络链路 —— 串口列表永远是空的，
        bootloader 的块协议根本没地方跑。写清楚，别让人反复插拔试。
      -->
      <div class="warn">
        <b>{t('full.full-big-c.firmware.noport.netTitle', { endpoint: s.linkEndpoint })}</b>
        {t('full.full-big-c.firmware.noport.bodyPre')}<code>/dev/ttyACM*</code>{t(
          'full.full-big-c.firmware.noport.bodyTail'
        )}
      </div>
    {:else}
      <div class="hint">{t('full.full-big-c.firmware.noport.hint')}</div>
    {/if}
  {/if}

  <!-- ---- 原生 USB DFU（proto/firmware.md §8）：独立组件，与上面的串口刷写互不影响 ---- -->
  <DfuPanel />
</div>

<style>
  .fw {
    height: 100%;
    display: flex;
    flex-direction: column;
    gap: 6px;
    padding: 8px;
    font-size: 12px;
    overflow: auto;
  }
  .iinfo {
    font-size: 11px;
    color: #35d07f;
    line-height: 1.4;
  }
  .iinfo.bad {
    color: #d9a441;
  }

  /* 板子检测条：一行说清「你以为要手填的 board_id，其实已经知道了」 */
  .detected {
    display: flex;
    align-items: center;
    gap: 8px;
    flex-wrap: wrap;
    padding: 5px 8px;
    border-radius: 6px;
    background: #16222d;
    border: 1px solid #24303d;
    font-size: 12px;
  }
  .detected b {
    color: #8aa4bb;
    font-weight: 600;
  }
  .detected .dname {
    color: #35d07f;
  }
  .detected .dname.bad {
    color: #d9a441;
  }
  .detected .did {
    color: #5d7486;
    font-variant-numeric: tabular-nums;
  }

  /* 警示块：与 AirframePanel / CalibPanel 的 .warn 同一套色。
     全站只有这一种「黄底 + 左不加边」的写法，不再自造第二套警示色。 */
  .warn {
    font-size: 11px;
    color: #d9a441;
    background: #2a2113;
    border: 1px solid #4a3a1d;
    border-radius: 4px;
    padding: 6px 8px;
    line-height: 1.65;
  }
  .warn b {
    color: #ffd479;
    font-weight: 600;
  }
  .warn code {
    color: #c9d7e2;
  }
  .hdr {
    display: flex;
    align-items: baseline;
    gap: 6px;
  }
  .stage {
    font-size: 16px;
    font-weight: 600;
  }
  .spin {
    color: #4aa3ff;
    animation: pulse 1s infinite alternate;
  }
  @keyframes pulse {
    from {
      opacity: 0.25;
    }
    to {
      opacity: 1;
    }
  }
  .grow {
    flex: 1;
  }
  .link {
    color: #5d7486;
    font-size: 11px;
    font-family: ui-monospace, monospace;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    max-width: 55%;
  }
  .bar {
    height: 8px;
    background: #16222d;
    border-radius: 4px;
    overflow: hidden;
  }
  .fill {
    height: 100%;
    background: #4aa3ff;
    transition: width 120ms linear;
  }
  .detail {
    color: #8aa4bb;
    font-size: 11px;
    min-height: 14px;
  }
  .tabs {
    display: flex;
    gap: 4px;
  }
  .tabs button {
    flex: 1;
  }
  /* 工具栏/页签按钮：与其余 11 个面板的 .tb 同值（FencePanel.tb、LogPanel.tb）。
     选中态用 .on（绿字），与 LogPanel .tab.on 一致，不再用整块填充色。 */
  .tb {
    padding: 2px 8px;
    background: #16222e;
    color: #cfe3f5;
    border: 1px solid #24303d;
    border-radius: 3px;
    font-size: 11px;
    cursor: pointer;
  }
  .tb:hover:not(:disabled) {
    background: #1d2c3a;
  }
  .tb.on {
    color: #35d07f;
    border-color: #1b2a36;
  }
  .row {
    display: flex;
    gap: 4px;
    align-items: center;
  }
  .row select,
  .row input {
    flex: 1;
    min-width: 0;
  }
  .row .baud {
    flex: 0 0 84px;
  }
  .row .bid {
    flex: 0 0 82px;
  }
  .hint {
    color: #5d7486;
    font-size: 11px;
  }
  .hint .bad {
    color: #ff6b6b;
  }
  .file {
    display: flex;
    gap: 6px;
    align-items: baseline;
    background: #16222d;
    border-radius: 4px;
    padding: 4px 6px;
  }
  .path {
    font-family: ui-monospace, monospace;
    font-size: 11px;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    direction: rtl;
    flex: 1;
  }
  .ok {
    color: #35d07f;
  }
  .dim {
    color: #5d7486;
    font-size: 11px;
  }
  .opts {
    display: flex;
    flex-wrap: wrap;
    gap: 10px;
    font-size: 11px;
    color: #8aa4bb;
  }
  .opts label,
  .confirm {
    display: flex;
    align-items: center;
    gap: 4px;
  }
  .confirm {
    color: #ffd479;
  }
  /* 主操作按钮：与 ActionsPanel / CameraPanel 的 .big 同值（含 hover 与三态配色） */
  .big {
    flex: 1;
    padding: 8px 6px;
    background: #12202c;
    color: #cfe3f5;
    border: 1px solid #24303d;
    border-radius: 4px;
    font-size: 12px;
    cursor: pointer;
  }
  .big:hover:not(:disabled) {
    background: #182838;
  }
  .big.ok {
    background: #12301f;
    border-color: #1f5a35;
    color: #8ee9b0;
  }
  .big.warn {
    background: #3a1d1d;
    border-color: #5a2a2a;
    color: #ffb0b0;
  }
  .note {
    font-size: 11px;
    color: #8aa4bb;
    word-break: break-all;
  }
  .note.bad {
    color: #ff6b6b;
  }
  .big:disabled,
  .tb:disabled {
    opacity: 0.5;
    cursor: not-allowed;
  }
</style>
