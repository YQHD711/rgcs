<script lang="ts">
  /**
   * ROS 富数据 / 文本专用视图。按 schema 自动选择：
   *   Image / CompressedImage → 图像；OccupancyGrid → 栅格地图；LaserScan → 激光扫描；
   *   PointCloud2 → 点云散点（XY/XZ/YZ 投影）；String / Log / DiagnosticArray → 文本 / 日志 / 诊断。
   */
  import { richKindForSchema, textKindForSchema, type RosRichMessage } from '../rosFeed';
  import { t, type MessageKey } from '../../lib/i18n/lang.svelte';

  /** 局部错误：存 key + 参数，切换语言时重新渲染 */
  type Note = { key: MessageKey; params?: Record<string, string | number> };

  /** 富数据类型名（不直接用 rosFeed 的中文标签，保证英文模式可读） */
  const KIND_LABEL_KEYS: Record<string, MessageKey> = {
    image: 'full.full-rest-b.rich.kindImage',
    compressed_image: 'full.full-rest-b.rich.kindImage',
    occupancy_grid: 'full.full-rest-b.rich.kindGrid',
    laser_scan: 'full.full-rest-b.rich.kindScan',
    point_cloud2: 'full.full-rest-b.rich.kindCloud'
  };
  function kindLabel(k: string): string {
    return t(KIND_LABEL_KEYS[k] ?? 'full.full-rest-b.rich.kindView');
  }

  let {
    schemaName,
    rich = null,
    error = '',
    latestValue = null
  }: {
    schemaName: string;
    rich?: RosRichMessage | null;
    error?: string;
    latestValue?: unknown;
  } = $props();

  let kind = $derived(richKindForSchema(schemaName));
  let textKind = $derived(textKindForSchema(schemaName));
  let localError = $state<Note | null>(null);
  let imageCanvas = $state<HTMLCanvasElement | undefined>();
  let gridCanvas = $state<HTMLCanvasElement | undefined>();
  let scanCanvas = $state<HTMLCanvasElement | undefined>();
  let cloudCanvas = $state<HTMLCanvasElement | undefined>();
  let cloudPlane = $state<'xy' | 'xz' | 'yz'>('xy');

  function b64ToBytes(b64: string): Uint8Array {
    const bin = atob(b64);
    const out = new Uint8Array(bin.length);
    for (let i = 0; i < bin.length; i++) out[i] = bin.charCodeAt(i);
    return out;
  }
  function asRecord(v: unknown): Record<string, unknown> {
    return v !== null && typeof v === 'object' ? (v as Record<string, unknown>) : {};
  }

  function drawRawImage(r: RosRichMessage, canvas: HTMLCanvasElement): void {
    localError = null;
    const d = r.data;
    const width = Number(d.width ?? 0);
    const height = Number(d.height ?? 0);
    const encoding = String(d.encoding ?? '').toLowerCase();
    const big = Boolean(d.isBigendian);
    const bytes = b64ToBytes(String(d.dataBase64 ?? ''));
    if (width <= 0 || height <= 0 || width > 16384 || height > 16384) {
      localError = { key: 'full.full-rest-b.rich.errImageSize', params: { width, height } };
      return;
    }
    const bppMap: Record<string, number> = {
      rgb8: 3,
      bgr8: 3,
      rgba8: 4,
      bgra8: 4,
      mono8: 1,
      '8uc1': 1,
      mono16: 2,
      '16uc1': 2,
      '32fc1': 4
    };
    const bpp = bppMap[encoding];
    if (!bpp) {
      localError = {
        key: 'full.full-rest-b.rich.errEncoding',
        params: { encoding: encoding || t('full.full-rest-b.rich.emptyEncoding') }
      };
      return;
    }
    const step = Number(d.step ?? width * bpp) || width * bpp;
    if (step < width * bpp || bytes.length < (height - 1) * step + width * bpp) {
      localError = {
        key: 'full.full-rest-b.rich.errImageData',
        params: { bytes: bytes.length, step, height }
      };
      return;
    }
    canvas.width = width;
    canvas.height = height;
    const ctx = canvas.getContext('2d');
    if (!ctx) return;
    const img = ctx.createImageData(width, height);
    const out = img.data;
    const le = !big;
    if (encoding === 'mono16' || encoding === '16uc1' || encoding === '32fc1') {
      const vals = new Float32Array(width * height);
      const dv = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
      let min = Infinity,
        max = -Infinity;
      for (let y = 0; y < height; y++) {
        const row = y * step;
        for (let x = 0; x < width; x++) {
          const off = row + x * bpp;
          const v = bpp === 2 ? dv.getUint16(off, le) / 65535 : dv.getFloat32(off, le);
          vals[y * width + x] = v;
          if (Number.isFinite(v)) {
            min = Math.min(min, v);
            max = Math.max(max, v);
          }
        }
      }
      const span = max > min ? max - min : 1;
      for (let i = 0; i < vals.length; i++) {
        const v = vals[i];
        const g = Number.isFinite(v) ? (bpp === 2 ? Math.round(v * 255) : Math.round(((v - min) / span) * 255)) : 0;
        out[i * 4] = g;
        out[i * 4 + 1] = g;
        out[i * 4 + 2] = g;
        out[i * 4 + 3] = 255;
      }
    } else {
      for (let y = 0; y < height; y++) {
        const row = y * step;
        for (let x = 0; x < width; x++) {
          const src = row + x * bpp;
          const dst = (y * width + x) * 4;
          if (bpp === 1) {
            out[dst] = out[dst + 1] = out[dst + 2] = bytes[src];
            out[dst + 3] = 255;
          } else if (encoding === 'rgb8' || encoding === 'rgba8') {
            out[dst] = bytes[src];
            out[dst + 1] = bytes[src + 1];
            out[dst + 2] = bytes[src + 2];
            out[dst + 3] = encoding === 'rgba8' ? bytes[src + 3] : 255;
          } else {
            out[dst] = bytes[src + 2];
            out[dst + 1] = bytes[src + 1];
            out[dst + 2] = bytes[src];
            out[dst + 3] = encoding === 'bgra8' ? bytes[src + 3] : 255;
          }
        }
      }
    }
    ctx.putImageData(img, 0, 0);
  }

  function drawGrid(r: RosRichMessage, canvas: HTMLCanvasElement): void {
    localError = null;
    const d = r.data;
    const width = Number(d.width ?? 0),
      height = Number(d.height ?? 0);
    const bytes = b64ToBytes(String(d.dataBase64 ?? ''));
    if (width <= 0 || height <= 0 || width > 8192 || height > 8192 || bytes.length !== width * height) {
      localError = { key: 'full.full-rest-b.rich.errGrid' };
      return;
    }
    canvas.width = width;
    canvas.height = height;
    const ctx = canvas.getContext('2d');
    if (!ctx) return;
    const img = ctx.createImageData(width, height);
    const out = img.data;
    for (let i = 0; i < bytes.length; i++) {
      const v = bytes[i] < 128 ? bytes[i] : bytes[i] - 256;
      let rr: number, gg: number, bb: number;
      if (v < 0) {
        rr = 55;
        gg = 62;
        bb = 72;
      } else {
        const t = Math.max(0, Math.min(100, v)) / 100;
        const shade = Math.round(235 - t * 215);
        rr = shade;
        gg = shade;
        bb = shade;
      }
      out[i * 4] = rr;
      out[i * 4 + 1] = gg;
      out[i * 4 + 2] = bb;
      out[i * 4 + 3] = 255;
    }
    ctx.putImageData(img, 0, 0);
  }

  function drawScan(r: RosRichMessage, canvas: HTMLCanvasElement): void {
    localError = null;
    const d = r.data;
    const ranges = Array.isArray(d.ranges) ? (d.ranges as unknown[]) : [];
    if (ranges.length === 0) {
      localError = { key: 'full.full-rest-b.rich.errNoRanges' };
      return;
    }
    const W = 600,
      H = 360,
      cx = 300,
      cy = 180,
      radius = 160;
    canvas.width = W;
    canvas.height = H;
    const ctx = canvas.getContext('2d');
    if (!ctx) return;
    ctx.fillStyle = '#0b131a';
    ctx.fillRect(0, 0, W, H);
    ctx.strokeStyle = '#1c2a38';
    ctx.lineWidth = 1;
    for (const frac of [0.25, 0.5, 0.75, 1]) {
      ctx.beginPath();
      ctx.arc(cx, cy, radius * frac, 0, Math.PI * 2);
      ctx.stroke();
    }
    ctx.beginPath();
    ctx.moveTo(cx - radius, cy);
    ctx.lineTo(cx + radius, cy);
    ctx.moveTo(cx, cy - radius);
    ctx.lineTo(cx, cy + radius);
    ctx.stroke();
    const rangeMin = Number(d.rangeMin ?? 0),
      rangeMax = Number(d.rangeMax ?? 0);
    const angleMin = Number(d.angleMin ?? 0),
      inc = Number(d.angleIncrement ?? 0);
    let maxFinite = 0;
    for (const v of ranges) {
      if (typeof v === 'number' && Number.isFinite(v)) maxFinite = Math.max(maxFinite, v);
    }
    const scaleMax = rangeMax > 0 && Number.isFinite(rangeMax) ? rangeMax : maxFinite || 1;
    let valid = 0;
    ctx.fillStyle = '#58d6ff';
    for (let i = 0; i < ranges.length; i++) {
      const v = ranges[i];
      if (typeof v !== 'number' || !Number.isFinite(v)) continue;
      if (v < rangeMin || (rangeMax > 0 && v > rangeMax)) continue;
      const a = angleMin + i * inc;
      const px = cx + Math.cos(a) * (v / scaleMax) * radius;
      const py = cy - Math.sin(a) * (v / scaleMax) * radius;
      ctx.fillRect(px - 1, py - 1, 2, 2);
      valid++;
    }
    ctx.fillStyle = '#6e889e';
    ctx.font = '11px ui-monospace, monospace';
    ctx.fillText('angles ' + angleMin.toFixed(3) + '…' + Number(d.angleMax ?? 0).toFixed(3) + ' rad', 8, 16);
    ctx.fillText('range ' + rangeMin.toFixed(2) + '…' + scaleMax.toFixed(2) + ' m · ' + valid + ' valid', 8, 32);
  }

  function readPointField(dv: DataView, off: number, datatype: number, le: boolean): number {
    switch (datatype) {
      case 1:
        return dv.getInt8(off);
      case 2:
        return dv.getUint8(off);
      case 3:
        return dv.getInt16(off, le);
      case 4:
        return dv.getUint16(off, le);
      case 5:
        return dv.getInt32(off, le);
      case 6:
        return dv.getUint32(off, le);
      case 7:
        return dv.getFloat32(off, le);
      case 8:
        return dv.getFloat64(off, le);
      default:
        return NaN;
    }
  }

  function drawCloud(r: RosRichMessage, canvas: HTMLCanvasElement, plane: 'xy' | 'xz' | 'yz'): void {
    localError = null;
    const d = r.data;
    const fields = Array.isArray(d.fields) ? (d.fields as Record<string, unknown>[]) : [];
    const width = Number(d.width ?? 0),
      height = Number(d.height ?? 0);
    const pointStep = Number(d.pointStep ?? 0),
      rowStep = Number(d.rowStep ?? width * pointStep) || width * pointStep;
    const bytes = b64ToBytes(String(d.dataBase64 ?? ''));
    if (width <= 0 || height <= 0 || pointStep <= 0) {
      localError = { key: 'full.full-rest-b.rich.errCloudMeta' };
      return;
    }
    const W = 600,
      H = 360,
      pad = 22;
    canvas.width = W;
    canvas.height = H;
    const ctx = canvas.getContext('2d');
    if (!ctx) return;
    ctx.fillStyle = '#0b131a';
    ctx.fillRect(0, 0, W, H);
    const byName = (n: string): { offset: number; datatype: number } | null => {
      const f = fields.find((x) => String(x.name ?? '').toLowerCase() === n);
      if (!f) return null;
      return { offset: Number(f.offset ?? 0), datatype: Number(f.datatype ?? 0) };
    };
    const fx = byName('x'),
      fy = byName('y'),
      fz = byName('z'),
      fi = byName('intensity') ?? byName('i');
    if (!fx || !fy) {
      localError = { key: 'full.full-rest-b.rich.errCloudXY' };
      return;
    }
    const dtypeSize = (dt: number): number => (dt <= 3 ? 1 : dt <= 5 ? 2 : dt <= 7 ? 4 : dt === 8 ? 8 : 0);
    const fEnd = (f: { offset: number; datatype: number } | null): number => (f ? f.offset + dtypeSize(f.datatype) : 0);
    const needed = Math.max(fEnd(fx), fEnd(fy), fEnd(fz), fEnd(fi));
    if (bytes.length < needed) {
      localError = { key: 'full.full-rest-b.rich.errCloudData' };
      return;
    }
    const dv = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
    const le = !d.isBigendian;
    const total = width * height;
    const stride = Math.max(1, Math.ceil(total / 40000));
    type Pt = { a: number; b: number; c: number };
    const pts: Pt[] = [];
    let minA = Infinity,
      maxA = -Infinity,
      minB = Infinity,
      maxB = -Infinity,
      minC = Infinity,
      maxC = -Infinity;
    for (let k = 0; k < total; k += stride) {
      const row = Math.floor(k / width),
        col = k % width;
      const base = row * rowStep + col * pointStep;
      if (base + needed > bytes.length) continue;
      const x = readPointField(dv, base + fx.offset, fx.datatype, le);
      const y = readPointField(dv, base + fy.offset, fy.datatype, le);
      const z = fz ? readPointField(dv, base + fz.offset, fz.datatype, le) : 0;
      const it = fi ? readPointField(dv, base + fi.offset, fi.datatype, le) : 0;
      const a = plane === 'xy' ? x : plane === 'xz' ? x : y;
      const b = plane === 'xy' ? y : z;
      if (!Number.isFinite(a) || !Number.isFinite(b)) continue;
      const c = Number.isFinite(z) ? z : Number.isFinite(it) ? it : 0;
      pts.push({ a, b, c });
      minA = Math.min(minA, a);
      maxA = Math.max(maxA, a);
      minB = Math.min(minB, b);
      maxB = Math.max(maxB, b);
      minC = Math.min(minC, c);
      maxC = Math.max(maxC, c);
    }
    if (pts.length === 0) {
      localError = { key: 'full.full-rest-b.rich.errNoPoints' };
      return;
    }
    const spanA = maxA > minA ? maxA - minA : 1,
      spanB = maxB > minB ? maxB - minB : 1;
    const scale = Math.min((W - pad * 2) / spanA, (H - pad * 2) / spanB);
    const offX = (W - spanA * scale) / 2,
      offY = (H - spanB * scale) / 2;
    const spanC = maxC > minC ? maxC - minC : 1;
    for (const p of pts) {
      const px = offX + (p.a - minA) * scale;
      const py = H - (offY + (p.b - minB) * scale);
      const t = (p.c - minC) / spanC;
      const hue = Math.round(220 - 220 * t);
      ctx.fillStyle = 'hsl(' + hue + ' 90% 62%)';
      ctx.fillRect(px - 1, py - 1, 2, 2);
    }
    ctx.fillStyle = '#6e889e';
    ctx.font = '11px ui-monospace, monospace';
    ctx.fillText(
      plane.toUpperCase() + ' · ' + total + ' points (' + pts.length + ' drawn, stride ' + stride + ')',
      8,
      16
    );
    ctx.fillText('fields: ' + fields.map((f) => String(f.name ?? '')).join(', '), 8, 32);
  }

  $effect(() => {
    if (kind === 'image' && rich && imageCanvas) drawRawImage(rich, imageCanvas);
  });
  $effect(() => {
    if (kind === 'occupancy_grid' && rich && gridCanvas) drawGrid(rich, gridCanvas);
  });
  $effect(() => {
    if (kind === 'laser_scan' && rich && scanCanvas) drawScan(rich, scanCanvas);
  });
  $effect(() => {
    if (kind === 'point_cloud2' && rich && cloudCanvas) drawCloud(rich, cloudCanvas, cloudPlane);
  });

  let diagStatuses = $derived.by(() => {
    if (textKind !== 'diagnostics') return [];
    const v = asRecord(latestValue);
    const arr = Array.isArray(v.status)
      ? (v.status as unknown[])
      : Array.isArray(v.statuses)
        ? (v.statuses as unknown[])
        : [];
    return arr.map((s) => asRecord(s));
  });
  let imageUrl = $derived.by(() => {
    if (kind !== 'compressed_image' || !rich) return '';
    const fmt = String(rich.data.format ?? 'jpeg').toLowerCase();
    const mime = fmt.includes('/') ? fmt : 'image/' + fmt.replace('jpg', 'jpeg');
    return 'data:' + mime + ';base64,' + String(rich.data.dataBase64 ?? '');
  });
  let metaText = $derived.by(() => {
    if (!rich) return '';
    const d = rich.data;
    switch (rich.kind) {
      case 'image':
        return t('full.full-rest-b.rich.metaImage', {
          width: String(d.width ?? '?'),
          height: String(d.height ?? '?'),
          encoding: String(d.encoding ?? ''),
          step: String(d.step ?? '?'),
          bytes: Math.floor((String(d.dataBase64 ?? '').length * 3) / 4)
        });
      case 'compressed_image':
        return t('full.full-rest-b.rich.metaCompressed', {
          format: String(d.format ?? '?'),
          bytes: Math.floor((String(d.dataBase64 ?? '').length * 3) / 4)
        });
      case 'occupancy_grid': {
        const o = asRecord(d.origin);
        return t('full.full-rest-b.rich.metaGrid', {
          width: String(d.width ?? '?'),
          height: String(d.height ?? '?'),
          resolution: String(d.resolution ?? '?'),
          x: Number(o.x ?? 0).toFixed(2),
          y: Number(o.y ?? 0).toFixed(2)
        });
      }
      case 'laser_scan': {
        const ranges = Array.isArray(d.ranges) ? d.ranges : [];
        return t('full.full-rest-b.rich.metaScan', {
          count: ranges.length,
          angleMin: Number(d.angleMin ?? 0).toFixed(2),
          angleMax: Number(d.angleMax ?? 0).toFixed(2),
          rangeMin: Number(d.rangeMin ?? 0).toFixed(2),
          rangeMax: Number(d.rangeMax ?? 0).toFixed(2)
        });
      }
      case 'point_cloud2':
        return (
          String(d.width ?? '?') +
          '×' +
          String(d.height ?? '?') +
          ' · pointStep ' +
          String(d.pointStep ?? '?') +
          ' · rowStep ' +
          String(d.rowStep ?? '?') +
          ' · fields ' +
          (Array.isArray(d.fields) ? d.fields.length : 0)
        );
      default:
        return '';
    }
  });
</script>

{#if error}<div class="warn">{t('full.full-rest-b.rich.payloadError', { error })}</div>{/if}
{#if localError}<div class="warn">{t(localError.key, localError.params)}</div>{/if}

{#if textKind}
  {#if textKind === 'string'}
    <pre class="textBox">{String(asRecord(latestValue).data ?? t('full.full-rest-b.rich.emptyString'))}</pre>
  {:else if textKind === 'log'}
    {@const v = asRecord(latestValue)}
    <pre class="textBox">[{String(v.level ?? '')}] {String(v.name ?? '')}: {String(v.msg ?? '')}{v.file
        ? ' (' + String(v.file) + ':' + String(v.line ?? '') + ')'
        : ''}</pre>
  {:else}
    <div class="diagList">
      {#each diagStatuses as s, i (i)}
        <div class="diagCard lvl{Number(s.level ?? 0)}">
          <div class="diagHead">
            <b>{String(s.name ?? t('full.full-rest-b.rich.unnamedNode'))}</b><span class="dim">
              {String(s.hardware_id ?? '')}
            </span><span class="lvlTag">
              {['OK', 'WARN', 'ERROR', 'STALE'][Number(s.level ?? 0)] ?? 'UNKNOWN'}
            </span>
          </div>
          <div>{String(s.message ?? '')}</div>
          {#if Array.isArray(s.values)}
            <div class="kvList">
              {#each s.values as kv, j (j)}
                <span class="kv">
                  <span class="dim">{String(asRecord(kv).key ?? '')}:</span>
                  {String(asRecord(kv).value ?? '')}
                </span>
              {/each}
            </div>
          {/if}
        </div>
      {/each}
      {#if diagStatuses.length === 0}<div class="empty">{t('full.full-rest-b.rich.noDiagnostics')}</div>{/if}
    </div>
  {/if}
{:else if kind}
  {#if !rich}
    <div class="empty">
      {t('full.full-rest-b.rich.waiting', { kind: kindLabel(kind) })}
    </div>
  {:else}
    <div class="richMeta"><span class="dim">{metaText}</span><span class="tag">seq {rich.seq}</span></div>
    {#if kind === 'image'}
      <div class="canvasWrap"><canvas bind:this={imageCanvas} class="pixelated"></canvas></div>
    {:else if kind === 'compressed_image'}
      {#if imageUrl}<div class="canvasWrap">
          <img
            src={imageUrl}
            alt="CompressedImage"
            onerror={() => (localError = { key: 'full.full-rest-b.rich.errDecodeImage' })}
          />
        </div>{/if}
    {:else if kind === 'occupancy_grid'}
      <div class="canvasWrap"><canvas bind:this={gridCanvas} class="pixelated"></canvas></div>
      <div class="legendScan">
        <span class="sw unknown"></span>{t('full.full-rest-b.rich.legendUnknown')} <span class="sw free"></span>{t(
          'full.full-rest-b.rich.legendFree'
        )}
        <span class="sw occ"></span>{t('full.full-rest-b.rich.legendOccupied')}
      </div>
    {:else if kind === 'laser_scan'}
      <div class="canvasWrap"><canvas bind:this={scanCanvas}></canvas></div>
    {:else if kind === 'point_cloud2'}
      <div class="row planeRow">
        {#each ['xy', 'xz', 'yz'] as p (p)}
          <button class="tb" class:on={cloudPlane === p} onclick={() => (cloudPlane = p as 'xy' | 'xz' | 'yz')}>
            {t('full.full-rest-b.rich.projection', { plane: p.toUpperCase() })}
          </button>
        {/each}
        <span class="dim">{t('full.full-rest-b.rich.cloudHint')}</span>
      </div>
      <div class="canvasWrap"><canvas bind:this={cloudCanvas}></canvas></div>
    {/if}
  {/if}
{:else}
  <div class="empty">{t('full.full-rest-b.rich.noRichView')}</div>
{/if}

<style>
  .warn {
    font-size: 11px;
    color: #ff8f8f;
    background: #2a1414;
    border: 1px solid #4a1d1d;
    border-radius: 3px;
    padding: 4px 7px;
    margin-bottom: 5px;
  }
  .empty {
    color: #5d7486;
    font-size: 11px;
    padding: 16px;
    text-align: center;
    border: 1px dashed #1c2a38;
    border-radius: 4px;
  }
  .richMeta {
    display: flex;
    align-items: center;
    gap: 8px;
    flex-wrap: wrap;
    margin-bottom: 4px;
  }
  .dim {
    color: #5d7486;
    font-size: 11px;
  }
  .tag {
    padding: 0 5px;
    font-size: 10px;
    color: #e7b06b;
    border: 1px solid #5a4a26;
    border-radius: 3px;
  }
  .canvasWrap {
    flex: 1;
    min-height: 0;
    overflow: auto;
    background: #0b131a;
    border: 1px solid #16222d;
    border-radius: 4px;
    padding: 4px;
    display: flex;
    align-items: flex-start;
    justify-content: center;
  }
  canvas,
  img {
    max-width: 100%;
    height: auto;
    display: block;
  }
  canvas {
    max-height: 60vh;
  }
  .pixelated {
    image-rendering: pixelated;
  }
  .legendScan {
    display: flex;
    align-items: center;
    gap: 5px;
    font-size: 10px;
    color: #6e889e;
  }
  .sw {
    width: 10px;
    height: 10px;
    display: inline-block;
    border: 1px solid #24303d;
    margin-left: 6px;
  }
  .sw.unknown {
    background: #373e48;
  }
  .sw.free {
    background: #e3e8ec;
  }
  .sw.occ {
    background: #14181c;
  }
  .row {
    display: flex;
    align-items: center;
    gap: 6px;
    flex-wrap: wrap;
  }
  .planeRow {
    margin-bottom: 4px;
  }
  .tb {
    padding: 2px 8px;
    background: #16222e;
    color: #cfe3f5;
    border: 1px solid #24303d;
    border-radius: 3px;
    font-size: 11px;
    cursor: pointer;
  }
  .tb.on {
    background: #1d3a52;
    border-color: #2f5f86;
  }
  .textBox {
    margin: 0;
    padding: 8px;
    background: #0b131a;
    border: 1px solid #16222d;
    border-radius: 4px;
    color: #cfe3f5;
    font-family: ui-monospace, monospace;
    font-size: 11px;
    line-height: 1.6;
    white-space: pre-wrap;
    word-break: break-word;
    max-height: 60vh;
    overflow: auto;
  }
  .diagList {
    display: flex;
    flex-direction: column;
    gap: 6px;
    overflow: auto;
  }
  .diagCard {
    border: 1px solid #24303d;
    border-left: 3px solid #4ea1ff;
    border-radius: 4px;
    padding: 5px 8px;
    font-size: 11px;
    display: flex;
    flex-direction: column;
    gap: 3px;
  }
  .diagCard.lvl1 {
    border-left-color: #e7b06b;
  }
  .diagCard.lvl2 {
    border-left-color: #ff7b7b;
  }
  .diagCard.lvl3 {
    border-left-color: #8a8f98;
  }
  .diagHead {
    display: flex;
    align-items: center;
    gap: 8px;
    flex-wrap: wrap;
  }
  .lvlTag {
    color: #9fc3e0;
    font-size: 10px;
    border: 1px solid #24303d;
    padding: 0 4px;
    border-radius: 3px;
  }
  .kvList {
    display: flex;
    flex-wrap: wrap;
    gap: 4px 12px;
  }
  .kv {
    font-family: ui-monospace, monospace;
    font-size: 10px;
  }
  .kv .dim {
    font-family: ui-monospace, monospace;
  }
</style>
