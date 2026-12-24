<script lang="ts">
  /**
   * RTK / NTRIP 注入面板（对应 MP 的 Setup > Optional Hardware > RTK/GPS Inject）。
   *
   * 这一版覆盖 **rover 侧**：把 caster 的 RTCM 差分数据取回来，经 MAVLink
   * `GPS_RTCM_DATA` 注入飞控，飞控再转给 GPS。基站配置（Survey-In）不在这里——
   * ArduPilot 的参数表里没有 survey-in 参数（`GPS_DRV_OPTIONS` 也没有对应的位），
   * 基站模式要靠 `GPS_TYPE` 选对应型号 + GPS 模块自己跑，属于另一个页面。
   */
  import { onMount } from 'svelte';
  import {
    rtk,
    startRtk,
    stopRtk,
    refreshRtkStatus,
    pushMapGga,
    resetGgaPushCache,
    type RtkForm,
    type RtkMode
  } from '../rtkFeed.svelte.ts';
  import { mapView, requestMapFocus } from '../mapView.svelte.ts';
  import { isPx4Now } from '../autopilotStore.svelte';
  import { t } from '../../lib/i18n/lang.svelte';
  import type { MessageKey } from '../../lib/i18n/translate';

  /** 上次填的连接参数（存在本地，不写进布局：密码不该进分享链接） */
  const FORM_KEY = 'rgcs.rtk.form';

  type Form = RtkForm;

  /** 表单结构版本。改了字段含义就抬一位，旧数据整体丢弃——
   *  否则用户会一直用着一份「端口存在挂载点里」的历史表单，而且看不出来。 */
  const FORM_VERSION = 2;

  function loadForm(): Form {
    const def: Form = {
      mode: 'ntrip',
      host: '',
      port: 2101,
      mount: '',
      user: '',
      pass: '',
      sendGga: true,
      serialPort: '',
      baud: 57600,
      ggaMode: 'auto',
      ggaLat: 0,
      ggaLon: 0,
      ggaAlt: 0
    };
    try {
      const raw = localStorage.getItem(FORM_KEY);
      if (raw === null) return def;
      const parsed = JSON.parse(raw) as Partial<Form> & { _v?: number };
      if (parsed._v !== FORM_VERSION) {
        // 旧版本的表单**不要整体丢掉**：用户填过的服务器/账号还是有效的，
        // 唯一确定坏掉的是「端口被存进了挂载点」那种错位。能救的就救回来。
        const oldMount = typeof parsed.mount === 'string' ? parsed.mount.trim() : '';
        const oldPort = typeof parsed.port === 'number' ? parsed.port : def.port;
        const mountIsPort = /^\d{2,5}$/.test(oldMount);
        return {
          ...def,
          host: typeof parsed.host === 'string' ? parsed.host : def.host,
          port: mountIsPort ? Number(oldMount) : oldPort,
          mount: mountIsPort ? '' : oldMount,
          user: typeof parsed.user === 'string' ? parsed.user : def.user,
          pass: typeof parsed.pass === 'string' ? parsed.pass : def.pass,
          ggaMode: typeof parsed.ggaMode === 'string' ? parsed.ggaMode : def.ggaMode
        };
      }
      const v = parsed;
      return {
        mode: (['ntrip', 'serial', 'udp-host', 'udp-client', 'tcp-client'] as const).includes(v.mode as RtkMode)
          ? (v.mode as RtkMode)
          : def.mode,
        serialPort: typeof v.serialPort === 'string' ? v.serialPort : def.serialPort,
        ggaMode: typeof v.ggaMode === 'string' ? v.ggaMode : def.ggaMode,
        ggaLat: typeof v.ggaLat === 'number' ? v.ggaLat : def.ggaLat,
        ggaLon: typeof v.ggaLon === 'number' ? v.ggaLon : def.ggaLon,
        ggaAlt: typeof v.ggaAlt === 'number' ? v.ggaAlt : def.ggaAlt,
        baud: typeof v.baud === 'number' ? v.baud : def.baud,
        host: typeof v.host === 'string' ? v.host : def.host,
        port: typeof v.port === 'number' ? v.port : def.port,
        mount: typeof v.mount === 'string' ? v.mount : def.mount,
        user: typeof v.user === 'string' ? v.user : def.user,
        pass: typeof v.pass === 'string' ? v.pass : def.pass,
        sendGga: typeof v.sendGga === 'boolean' ? v.sendGga : def.sendGga
      };
    } catch {
      return def;
    }
  }

  let form = $state<Form>(loadForm());
  let busy = $state(false);

  function saveForm(): void {
    try {
      localStorage.setItem(FORM_KEY, JSON.stringify({ ...form, _v: FORM_VERSION }));
    } catch {
      /* 隐私模式：不影响本次会话 */
    }
  }

  /**
   * **边改边存**。原来只在点「连接」时保存，用户填完直接刷新就全丢了 ——
   * 而这些字段（服务器、账号）本来就是「配一次用很久」的东西。
   * 用 $effect 读一遍表单字段建立依赖，改动后 400 ms 落盘。
   */
  let saveTimer = 0;
  $effect(() => {
    // 逐个读，保证这些字段变化都会触发（对象展开在 $state 上同样能追踪）
    const snap: Form = { ...form };
    window.clearTimeout(saveTimer);
    saveTimer = window.setTimeout(() => {
      try {
        localStorage.setItem(FORM_KEY, JSON.stringify({ ...snap, _v: FORM_VERSION }));
      } catch {
        /* 隐私模式：忽略 */
      }
    }, 400);
  });

  async function connect(): Promise<void> {
    saveForm();
    busy = true;
    await startRtk(form);
    busy = false;
  }

  async function disconnect(): Promise<void> {
    busy = true;
    await stopRtk();
    busy = false;
  }

  onMount(() => {
    void refreshRtkStatus();
  });

  // 选了地图来源时，把地图坐标持续推给后端。
  // 地图中心会随拖动变，所以这里不能只在连接时推一次。
  // 切换来源时清掉推送去重缓存，保证新模式的值一定送达后端
  $effect(() => {
    void form.ggaMode;
    resetGgaPushCache();
  });

  $effect(() => {
    if (form.ggaMode !== 'map-center' && form.ggaMode !== 'map-picked') return;
    let lat: number;
    let lon: number;
    if (form.ggaMode === 'map-center') {
      // 地图没就绪时**不要**拿默认值顶上（否则会把北京当 GGA 报出去）
      if (!mapView.ready) return;
      lat = mapView.centerLat;
      lon = mapView.centerLon;
    } else {
      // 选定点：没选过就不推，让后端继续用上一次的有效值，而不是塞一个 NaN/0
      if (mapView.pickedLat === null || mapView.pickedLon === null) return;
      lat = mapView.pickedLat;
      lon = mapView.pickedLon;
    }
    if (!Number.isFinite(lat) || !Number.isFinite(lon)) return;
    void pushMapGga(lat, lon, true);
  });

  const streaming = $derived(rtk.state === 'streaming');

  /** 两点间距离（米）。用 haversine：这里只关心「几十米还是几公里」，不用精算。 */
  function distM(lat1: number, lon1: number, lat2: number, lon2: number): number {
    const R = 6371000;
    const dLat = ((lat2 - lat1) * Math.PI) / 180;
    const dLon = ((lon2 - lon1) * Math.PI) / 180;
    const a =
      Math.sin(dLat / 2) ** 2 +
      Math.cos((lat1 * Math.PI) / 180) * Math.cos((lat2 * Math.PI) / 180) * Math.sin(dLon / 2) ** 2;
    return 2 * R * Math.asin(Math.sqrt(a));
  }

  /**
   * 基准站到当前 GGA 上报点的距离。
   *
   * 这个数比坐标本身有用：VRS 的虚拟站就设在流动站附近，几百米说明改正数
   * 正对你这一片；如果是几十公里，那基本是「用了别人那片区域的改正数」，
   * 定位精度会明显变差。
   */
  const baseToGga = $derived.by(() => {
    const rtcm = rtk.rtcm;
    if (rtcm?.base_lat == null || rtcm.base_lon == null) return null;
    if (rtk.gga_lat == null || rtk.gga_lon == null) return null;
    return distM(rtcm.base_lat, rtcm.base_lon, rtk.gga_lat, rtk.gga_lon);
  });
  /** 每种数据源要求填的字段不一样：串口要端口名，NTRIP 要 host+挂载点，其余要 host */
  const canConnect = $derived.by(() => {
    switch (form.mode) {
      case 'serial':
        return form.serialPort.trim() !== '';
      case 'ntrip':
        return form.host.trim() !== '' && form.mount.trim() !== '';
      case 'udp-host':
        return true;
      default:
        return form.host.trim() !== '';
    }
  });
  const MODES: { id: RtkMode; labelKey: MessageKey }[] = [
    { id: 'ntrip', labelKey: 'full.full-rest-a.rtk.mode.ntrip' },
    { id: 'serial', labelKey: 'full.full-rest-a.rtk.mode.serial' },
    { id: 'udp-host', labelKey: 'full.full-rest-a.rtk.mode.udpHost' },
    { id: 'udp-client', labelKey: 'full.full-rest-a.rtk.mode.udpClient' },
    { id: 'tcp-client', labelKey: 'full.full-rest-a.rtk.mode.tcpClient' }
  ];
  const FIX_TEXT: Record<string, MessageKey> = {
    fixed: 'full.full-rest-a.rtk.fix.fixed',
    float: 'full.full-rest-a.rtk.fix.float',
    dgps: 'full.full-rest-a.rtk.fix.dgps',
    '3d': 'full.full-rest-a.rtk.fix.3d',
    none: 'full.full-rest-a.rtk.fix.none'
  };
  const GGA_SOURCE_KEYS: Record<string, MessageKey> = {
    vehicle: 'full.full-rest-a.rtk.gga.vehicle',
    manual: 'full.full-rest-a.rtk.gga.manual',
    ip: 'full.full-rest-a.rtk.gga.ip',
    none: 'full.full-rest-a.rtk.gga.none'
  };
  const CONSTELLATION_KEYS: Record<string, MessageKey> = {
    gps: 'full.full-rest-a.rtk.constellation.gps',
    glonass: 'full.full-rest-a.rtk.constellation.glonass',
    galileo: 'full.full-rest-a.rtk.constellation.galileo',
    sbas: 'full.full-rest-a.rtk.constellation.sbas',
    qzss: 'full.full-rest-a.rtk.constellation.qzss',
    beidou: 'full.full-rest-a.rtk.constellation.beidou'
  };
  function lookupLabel(keys: Record<string, MessageKey>, k: string, fallback: string): string {
    const key = keys[k];
    return key === undefined ? fallback : t(key);
  }
  const fixText = $derived(lookupLabel(FIX_TEXT, rtk.gps?.fix ?? 'none', '—'));
  const fixTone = $derived(rtk.gps?.fix === 'fixed' ? 'ok' : rtk.gps?.fix === 'float' ? 'warn' : 'off');

  function fmtBps(n: number): string {
    if (n <= 0) return '—';
    if (n < 1000) return n + ' bps';
    if (n < 1000000) return (n / 1000).toFixed(1) + ' kbps';
    return (n / 1000000).toFixed(2) + ' Mbps';
  }
</script>

<div class="rtk">
  <div class="head">
    <!-- 标题不写死数据源：本面板支持 NTRIP / 串口 / UDP / TCP 五种源，
         选串口时标题仍写 NTRIP 会与下方「数据源」自相矛盾。 -->
    <span class="title">{t('full.full-rest-a.rtk.title')}</span>
    <span
      class="st"
      data-tone={streaming ? 'ok' : rtk.state === 'error' ? 'bad' : rtk.state === 'connecting' ? 'wait' : 'off'}
    >
      {rtk.state === 'idle'
        ? t('full.full-rest-a.rtk.state.idle')
        : rtk.state === 'connecting'
          ? t('full.full-rest-a.rtk.state.connecting')
          : rtk.state === 'streaming'
            ? t('full.full-rest-a.rtk.state.streaming')
            : t('full.full-rest-a.rtk.state.error')}
    </span>
  </div>

  {#if rtk.error !== ''}
    <div class="err">{rtk.error}</div>
  {/if}

  <!-- 差分状态：fix 来自 GPS_RAW_INT.fix_type，基线与精度来自 GPS_RTK -->
  {#if rtk.source !== ''}
    <div class="src">{t('full.full-rest-a.rtk.source')}<code>{rtk.source}</code></div>
  {/if}

  <div class="grid">
    <div class="cell">
      <span class="k">{t('full.full-rest-a.rtk.stat.position')}</span>
      <span class="v" data-tone={fixTone}>{fixText}</span>
    </div>
    <div class="cell">
      <span class="k">{t('full.full-rest-a.rtk.stat.sats')}</span>
      <span class="v">{rtk.gps?.nsats ?? '—'}</span>
    </div>
    <div class="cell">
      <span class="k">{t('full.full-rest-a.rtk.stat.baseline')}</span>
      <span class="v">{rtk.gps ? (rtk.gps.baseline_mm / 1000).toFixed(3) + ' m' : '—'}</span>
    </div>
    <div class="cell">
      <span class="k">{t('full.full-rest-a.rtk.stat.accuracy')}</span>
      <span class="v">{rtk.gps ? (rtk.gps.accuracy_mm / 1000).toFixed(3) + ' m' : '—'}</span>
    </div>
    <div class="cell">
      <span class="k">{t('full.full-rest-a.rtk.stat.iar')}</span>
      <span class="v">{rtk.gps?.iar ?? '—'}</span>
    </div>
    <div class="cell">
      <span class="k">{t('full.full-rest-a.rtk.stat.injectRate')}</span>
      <span class="v">{fmtBps(rtk.bps)}</span>
    </div>
    <div class="cell">
      <span class="k">{t('full.full-rest-a.rtk.stat.received')}</span>
      <span class="v">{(rtk.bytes / 1024).toFixed(0)} KB</span>
    </div>
    <div class="cell">
      <span class="k">{t('full.full-rest-a.rtk.stat.frames')}</span>
      <span class="v" class:bad={streaming && rtk.frames === 0}>{rtk.frames}</span>
    </div>
    <div class="cell">
      <span class="k">{t('full.full-rest-a.rtk.stat.ggaSource')}</span>
      <span class="v" data-tone={rtk.gga_source === 'vehicle' ? 'ok' : rtk.gga_source === 'none' ? 'off' : 'warn'}>
        {lookupLabel(GGA_SOURCE_KEYS, rtk.gga_source, '—')}
      </span>
    </div>
    <div class="cell">
      <span class="k">{t('full.full-rest-a.rtk.stat.dropped')}</span>
      <span class="v" class:bad={rtk.dropped > 0}>{rtk.dropped} B</span>
    </div>
  </div>

  <!-- RTCM 明细：对应 MP 页面下半部分（消息 ID / 星座时效 / 基准站） -->
  {#if rtk.rtcm}
    <div class="sep">{t('full.full-rest-a.rtk.rtcm.ageTitle')}</div>
    <div class="consts">
      {#each rtk.rtcm.constellations as c (c.key)}
        <span class="cdot" data-on={c.age_s !== null && c.age_s < 30}></span>
        <span class="cname">
          {lookupLabel(CONSTELLATION_KEYS, c.key, c.key)}
        </span>
        <span class="cage">{c.age_s === null ? '—' : c.age_s.toFixed(1) + 's'}</span>
      {/each}
      <span class="cdot" data-on={rtk.rtcm.base_age_s !== null && rtk.rtcm.base_age_s < 60}></span>
      <span class="cname">{t('full.full-rest-a.rtk.constellation.base')}</span>
      <span class="cage">{rtk.rtcm.base_age_s === null ? '—' : rtk.rtcm.base_age_s.toFixed(1) + 's'}</span>
    </div>

    <div class="sep">{t('full.full-rest-a.rtk.rtcm.msgIds')}</div>
    <div class="msgs">
      {#each rtk.rtcm.msg_ids as m (m.id)}
        <span class="msg" class:stale={m.age_s > 30}>
          <b>{m.id}</b><i>{m.count}</i>
        </span>
      {/each}
      {#if rtk.rtcm.msg_ids.length === 0}<span class="hint">{t('full.full-rest-a.rtk.rtcm.noMessages')}</span>{/if}
    </div>

    {#if rtk.rtcm.base_lat !== null && rtk.rtcm.base_lon !== null}
      <div class="src">
        {t('full.full-rest-a.rtk.base.label')}<code>
          {rtk.rtcm.base_lat.toFixed(6)}, {rtk.rtcm.base_lon.toFixed(6)}
        </code>
        {#if rtk.rtcm.base_alt !== null}<span class="dim">· {rtk.rtcm.base_alt.toFixed(1)} m</span>{/if}
        {#if baseToGga !== null}
          <span class="dist" title={t('full.full-rest-a.rtk.base.distanceTitle')}>
            {t('full.full-rest-a.rtk.base.distance', {
              d: baseToGga < 1000 ? baseToGga.toFixed(0) + ' m' : (baseToGga / 1000).toFixed(1) + ' km'
            })}
          </span>
        {/if}
      </div>
    {:else}
      <div class="src">{t('full.full-rest-a.rtk.base.missing')}</div>
    {/if}
    <div class="src">{t('full.full-rest-a.rtk.injected')}<code>{(rtk.rtcm.sent_bytes / 1024).toFixed(1)} KB</code></div>
    <div class="btns">
      {#if rtk.rtcm.base_lat !== null && rtk.rtcm.base_lon !== null}
        <button class="btn" onclick={() => requestMapFocus(rtk.rtcm!.base_lat!, rtk.rtcm!.base_lon!, 15)}>
          {t('full.full-rest-a.rtk.btn.showBase')}
        </button>
      {/if}
      {#if rtk.gga_lat !== null && rtk.gga_lon !== null}
        <button class="btn" onclick={() => requestMapFocus(rtk.gga_lat!, rtk.gga_lon!, 16)}>
          {t('full.full-rest-a.rtk.btn.showGga')}
        </button>
      {/if}
    </div>
  {/if}
  <div class="hint">
    {t('full.full-rest-a.rtk.hint.inject1')}<code>GPS_RTCM_DATA</code>{t('full.full-rest-a.rtk.hint.inject2')}<code>
      fix_type
    </code>{t('full.full-rest-a.rtk.hint.inject3')}
  </div>

  <div class="sep">{t('full.full-rest-a.rtk.sep.sources')}</div>
  <div class="form">
    <label>
      <span>{t('full.full-rest-a.rtk.field.mode')}</span>
      <select bind:value={form.mode}>
        {#each MODES as m (m.id)}
          <option value={m.id}>{t(m.labelKey)}</option>
        {/each}
      </select>
    </label>

    {#if form.mode === 'serial'}
      <label>
        <span>{t('full.full-rest-a.rtk.field.serial')}</span>
        <input bind:value={form.serialPort} placeholder="COM14" autocomplete="off" />
      </label>
      <label>
        <span>{t('full.full-rest-a.rtk.field.baud')}</span>
        <select bind:value={form.baud}>
          {#each [9600, 19200, 38400, 57600, 115200, 230400, 460800, 921600] as b (b)}
            <option value={b}>{b}</option>
          {/each}
        </select>
      </label>
      <div class="hint">{t('full.full-rest-a.rtk.hint.serial')}</div>
    {:else if form.mode === 'udp-host'}
      <label>
        <span>{t('full.full-rest-a.rtk.field.localPort')}</span>
        <input type="number" bind:value={form.port} />
      </label>
      <div class="hint">{t('full.full-rest-a.rtk.hint.udpHost')}</div>
    {:else if form.mode === 'udp-client'}
      <label>
        <span>{t('full.full-rest-a.rtk.field.remoteHost')}</span>
        <input bind:value={form.host} placeholder="192.168.1.10" autocomplete="off" />
      </label>
      <label>
        <span>{t('full.full-rest-a.rtk.field.remotePort')}</span>
        <input type="number" bind:value={form.port} />
      </label>
    {:else if form.mode === 'tcp-client'}
      <label>
        <span>{t('full.full-rest-a.rtk.field.remoteHost')}</span>
        <input bind:value={form.host} placeholder="192.168.1.10" autocomplete="off" />
      </label>
      <label>
        <span>{t('full.full-rest-a.rtk.field.remotePort')}</span>
        <input type="number" bind:value={form.port} />
      </label>
    {:else}
      <label>
        <span>{t('full.full-rest-a.rtk.field.server')}</span>
        <input bind:value={form.host} placeholder="rtk.example.com" autocomplete="off" />
      </label>
      <label>
        <span>{t('full.full-rest-a.rtk.field.port')}</span>
        <input type="number" bind:value={form.port} />
      </label>
      <label>
        <span>{t('full.full-rest-a.rtk.field.mount')}</span>
        <input bind:value={form.mount} placeholder="RTCM32_GGB" autocomplete="off" />
      </label>
      <label>
        <span>{t('full.full-rest-a.rtk.field.user')}</span>
        <input bind:value={form.user} autocomplete="off" />
      </label>
      <label>
        <span>{t('full.full-rest-a.rtk.field.pass')}</span>
        <input type="password" bind:value={form.pass} autocomplete="off" />
      </label>
      <label>
        <span>{t('full.full-rest-a.rtk.field.ggaMode')}</span>
        <select bind:value={form.ggaMode}>
          <option value="auto">{t('full.full-rest-a.rtk.gga.auto')}</option>
          <option value="vehicle">{t('full.full-rest-a.rtk.gga.vehicle')}</option>
          <option value="manual">{t('full.full-rest-a.rtk.gga.manual')}</option>
          <option value="map-center">{t('full.full-rest-a.rtk.gga.mapCenter')}</option>
          <option value="map-picked">{t('full.full-rest-a.rtk.gga.mapPicked')}</option>
          <option value="ip">{t('full.full-rest-a.rtk.gga.ip')}</option>
        </select>
      </label>
      {#if form.ggaMode === 'manual'}
        <label>
          <span>{t('full.full-rest-a.rtk.field.lat')}</span>
          <input
            type="number"
            step="0.000001"
            value={form.ggaLat}
            oninput={(e) => (form.ggaLat = Number((e.currentTarget as HTMLInputElement).value))}
          />
        </label>
        <label>
          <span>{t('full.full-rest-a.rtk.field.lon')}</span>
          <input
            type="number"
            step="0.000001"
            value={form.ggaLon}
            oninput={(e) => (form.ggaLon = Number((e.currentTarget as HTMLInputElement).value))}
          />
        </label>
        <label>
          <span>{t('full.full-rest-a.rtk.field.alt')}</span>
          <input
            type="number"
            value={form.ggaAlt}
            oninput={(e) => (form.ggaAlt = Number((e.currentTarget as HTMLInputElement).value))}
          />
        </label>
      {/if}
      {#if form.ggaMode === 'map-center'}
        <div class="hint">
          {t('full.full-rest-a.rtk.hint.mapCenter')}<code>
            {mapView.ready
              ? mapView.centerLat.toFixed(5) + ', ' + mapView.centerLon.toFixed(5)
              : t('full.full-rest-a.rtk.map.notReady')}
          </code>
        </div>
      {:else if form.ggaMode === 'map-picked'}
        <div class="hint">
          {t('full.full-rest-a.rtk.hint.mapPicked')}
          {#if mapView.pickedLat !== null && mapView.pickedLon !== null}
            {t('full.full-rest-a.rtk.map.current')}<code>
              {mapView.pickedLat.toFixed(5)}, {mapView.pickedLon.toFixed(5)}
            </code>
          {:else}
            <b>{t('full.full-rest-a.rtk.map.noPickStrong')}</b>{t('full.full-rest-a.rtk.map.noPickAfter')}
          {/if}
        </div>
      {/if}
    {/if}
  </div>
  <div class="btns">
    {#if streaming || rtk.state === 'connecting'}
      <button class="btn danger" disabled={busy} onclick={disconnect}>{t('full.full-rest-a.rtk.disconnect')}</button>
    {:else}
      <button class="btn" disabled={busy || !canConnect} onclick={connect}>{t('full.full-rest-a.rtk.connect')}</button>
    {/if}
    {#if rtk.note !== ''}<span class="note">{rtk.note}</span>{/if}
  </div>

  {#if isPx4Now()}
    <div class="hint px4">
      {t('full.full-rest-a.rtk.hint.px4a')}<code>GPS_RTCM_DATA</code>{t('full.full-rest-a.rtk.hint.px4b')}<code>
        GPS_INJECT_TO
      </code>{t('full.full-rest-a.rtk.hint.px4c')}
    </div>
  {/if}
</div>

<style>
  .rtk {
    display: flex;
    flex-direction: column;
    gap: 6px;
    padding: 8px;
    height: 100%;
    overflow: auto;
    font-size: 11px;
    color: #c9d7e2;
  }
  .head {
    display: flex;
    align-items: center;
    gap: 8px;
  }
  .title {
    color: #8aa4bb;
  }
  .st {
    margin-left: auto;
    padding: 1px 8px;
    border: 1px solid #24303d;
    border-radius: 999px;
    font-size: 11px;
  }
  .st[data-tone='ok'] {
    color: #35d07f;
    border-color: #1f6b43;
  }
  .st[data-tone='wait'] {
    color: #4aa3ff;
    border-color: #1f4a6b;
  }
  .st[data-tone='bad'] {
    color: #ff6b6b;
    border-color: #6b2128;
  }
  .st[data-tone='off'] {
    color: #7b8fa1;
  }
  .src {
    font-size: 11px;
    color: #6c8399;
  }
  .src code {
    color: #9ab8d4;
  }
  .err {
    font-size: 11px;
    line-height: 1.5;
    padding: 4px 6px;
    color: #ff9b9b;
    background: #1d1013;
    border: 1px solid #4a2128;
    border-radius: 3px;
  }
  .grid {
    display: grid;
    grid-template-columns: repeat(auto-fit, minmax(7rem, 1fr));
    gap: 4px;
  }
  .cell {
    display: flex;
    flex-direction: column;
    gap: 1px;
    padding: 4px 6px;
    background: #0d1922;
    border: 1px solid #1b2a36;
    border-radius: 3px;
  }
  .k {
    font-size: 11px;
    color: #5d7486;
  }
  .v {
    font-size: 12px;
    color: #cfe3f5;
  }
  .v[data-tone='ok'] {
    color: #35d07f;
  }
  .v[data-tone='warn'] {
    color: #f0b429;
  }
  .v[data-tone='off'] {
    color: #7b8fa1;
  }
  .v.bad {
    color: #ff6b6b;
  }
  .hint {
    font-size: 11px;
    line-height: 1.6;
    color: #6c8399;
  }
  .hint code {
    color: #9ab8d4;
  }
  .hint.px4 {
    color: #7f8f9d;
  }
  .sep {
    margin-top: 4px;
    padding-top: 5px;
    font-size: 11px;
    color: #5d7486;
    border-top: 1px solid #16222d;
  }
  .form {
    display: flex;
    flex-direction: column;
    gap: 4px;
  }
  .form label {
    display: grid;
    grid-template-columns: 4.5rem 1fr;
    align-items: center;
    gap: 6px;
  }
  .form label > span {
    font-size: 11px;
    color: #5d7486;
  }
  .form input:not([type='checkbox']) {
    font: inherit;
    font-size: 11px;
    padding: 3px 6px;
    color: #cfe3f5;
    background: #0a1218;
    border: 1px solid #24303d;
    border-radius: 3px;
  }
  .form label.chk {
    grid-template-columns: auto 1fr;
    align-items: center;
  }
  .form label.chk span {
    color: #8aa4bb;
  }
  .consts {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 4px 6px;
    font-size: 11px;
  }
  .cdot {
    width: 8px;
    height: 8px;
    border-radius: 2px;
    background: #7a2f38;
    border: 1px solid #4a2128;
  }
  .cdot[data-on='true'] {
    background: #35d07f;
    border-color: #1f6b43;
  }
  .cname {
    color: #8aa4bb;
  }
  .cage {
    color: #5d7486;
    margin-right: 8px;
  }
  .msgs {
    display: flex;
    flex-wrap: wrap;
    gap: 4px;
  }
  .msg {
    display: inline-flex;
    gap: 4px;
    padding: 1px 5px;
    font-size: 11px;
    color: #9ab8d4;
    background: #0d1922;
    border: 1px solid #1b2a36;
    border-radius: 3px;
  }
  .msg i {
    color: #5d7486;
    font-style: normal;
  }
  .msg.stale {
    opacity: 0.45;
  }
  .dim {
    color: #5d7486;
  }
  .dist {
    margin-left: 6px;
    color: #8ee9b0;
  }

  .btns {
    display: flex;
    align-items: center;
    gap: 8px;
    margin-top: 2px;
  }
  .btn {
    font: inherit;
    font-size: 11px;
    padding: 3px 12px;
    color: #cfe3f5;
    background: #16222e;
    border: 1px solid #24303d;
    border-radius: 3px;
    cursor: pointer;
  }
  .btn:hover:not(:disabled) {
    background: #1d2c3a;
  }
  .btn:disabled {
    color: #5a6a76;
    cursor: not-allowed;
  }
  .btn.danger {
    color: #ffc9c9;
    background: #1d1013;
    border-color: #4a2128;
  }
  .note {
    font-size: 11px;
    color: #8ee9b0;
  }
</style>
