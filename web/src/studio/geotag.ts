/**
 * GeoTAG 影像打点（对标 MP / QGC 的 GeoTAG）：把拍照瞬间的本机 GPS 坐标
 * 写进 PNG 的 tEXt 块，并另出一份 JSON sidecar。
 *
 * 为什么用 tEXt 而不是 EXIF：
 *   - 截图来自 canvas.toBlob('image/png')，是 PNG 不是 JPEG；PNG 没有 EXIF APP1，
 *     它的标准元数据通道是 tEXt / iTXt / eXIf(QGC 生态支持不一)。tEXt 最通用，
 *     任何 PNG 阅读器都能读，且不会破坏图像数据。
 *   - 记录做成"关键字: 值"的可读文本，外部脚本按关键字解析即可，不依赖私有库。
 *
 * 块插入遵循 PNG 规范：签名后第一个块必须是 IHDR，tEXt 插在 IHDR 之后、IDAT 之前，
 * 并对"类型 + 数据"算 CRC32（IEEE）。写入只追加块，不改动原像素数据。
 */

import { translate, type MessageKey, type UiLocale } from '../lib/i18n/translate.ts';

/** 纯模块不在 Svelte 运行时里：优先显式 locale；省略时读 setLang 写入的 rgcs.lang（Node/测试下回退 zh-CN）。 */
function runtimeLocale(): UiLocale {
  try {
    const ls = (globalThis as { localStorage?: { getItem(k: string): string | null } }).localStorage;
    return ls?.getItem('rgcs.lang') === 'en' ? 'en' : 'zh-CN';
  } catch {
    return 'zh-CN';
  }
}
const tr = (key: MessageKey, params?: Record<string, string | number>): string =>
  translate(runtimeLocale(), key, params);
/** 一条打点记录（所有坐标是度，时间为 UTC ISO 字符串）。 */
export interface GeotagRecord {
  lat: number;
  lon: number;
  altMsl: number;
  fixType: number;
  sats: number;
  /** UTC ISO 8601（截图时刻，本机时钟） */
  utc: string;
  /** 数据来源标注 */
  source: string;
}

/** 遥测快照读取接口（便于测试注入，不直接耦合 telemetry 模块）。 */
export interface GeotagSource {
  get(): Float32Array;
  hasSeen(id: number): boolean;
}

/** 遥测字段 id（与 crates/telemetry/src/fields.rs 一致）。 */
export const F = {
  LAT: 7,
  LON: 8,
  ALT_MSL: 9,
  GPS_FIX: 27,
  GPS_SATS: 28,
  GPS_LAT: 31,
  GPS_LON: 32,
  GPS_ALT: 33
} as const;

/** 从遥测快照构造打点记录；无有效定位返回 null（不造假坐标）。 */
export function recordFrom(snapshot: GeotagSource, now = new Date()): GeotagRecord | null {
  const v = snapshot.get();
  const pick = (primary: number, fallback: number): number | null => {
    if (snapshot.hasSeen(primary)) return v[primary];
    if (snapshot.hasSeen(fallback)) return v[fallback];
    return null;
  };
  const lat = pick(F.GPS_LAT, F.LAT);
  const lon = pick(F.GPS_LON, F.LON);
  const alt = pick(F.GPS_ALT, F.ALT_MSL);
  const fix = snapshot.hasSeen(F.GPS_FIX) ? v[F.GPS_FIX] : 0;
  if (lat === null || lon === null || !Number.isFinite(lat) || !Number.isFinite(lon)) return null;
  if (Math.abs(lat) > 90 || Math.abs(lon) > 180) return null;
  // fix_type < 2 视为未定位；(0,0) 是 GPS 默认值，同样拒绝
  if (fix < 2) return null;
  if (Math.abs(lat) < 1e-6 && Math.abs(lon) < 1e-6) return null;
  return {
    lat,
    lon,
    altMsl: alt !== null && Number.isFinite(alt) ? alt : 0,
    fixType: Math.round(fix),
    sats: snapshot.hasSeen(F.GPS_SATS) ? Math.max(0, Math.round(v[F.GPS_SATS])) : 0,
    utc: now.toISOString(),
    source: snapshot.hasSeen(F.GPS_LAT) ? 'GPS_RAW_INT' : 'GLOBAL_POSITION_INT'
  };
}

/** tEXt 关键字（按 GPS 惯例命名，便于外部工具识别）。 */
export const TAG_KEYS = {
  LAT: 'GPSLatitude',
  LON: 'GPSLongitude',
  ALT: 'GPSAltitude',
  UTC: 'GPSTimeStamp',
  FIX: 'GPSFixType',
  SATS: 'GPSSatellites',
  SOURCE: 'GPSource'
} as const;

/** 把记录转成 tEXt 关键字→文本（固定顺序，便于测试与解析）。 */
export function toTextPairs(record: GeotagRecord): Array<[string, string]> {
  return [
    [TAG_KEYS.LAT, record.lat.toFixed(7)],
    [TAG_KEYS.LON, record.lon.toFixed(7)],
    [TAG_KEYS.ALT, record.altMsl.toFixed(2)],
    [TAG_KEYS.UTC, record.utc],
    [TAG_KEYS.FIX, String(record.fixType)],
    [TAG_KEYS.SATS, String(record.sats)],
    [TAG_KEYS.SOURCE, record.source]
  ];
}

/** 生成 sidecar JSON（UTF-8，供图片管理/后处理脚本读取）。 */
export function sidecarJson(record: GeotagRecord): string {
  return (
    JSON.stringify(
      {
        format: 'rgcs-geotag/1',
        ...record,
        get note() {
          return tr('full.full-studio.geotag.coordinatesComeFromLocalGps');
        }
      },
      null,
      2
    ) + '\n'
  );
}

// ---- PNG 块操作 -----------------------------------------------------------

const PNG_SIG = [137, 80, 78, 71, 13, 10, 26, 10];
const CRC_TABLE = buildCrcTable();

function buildCrcTable(): Uint32Array {
  const t = new Uint32Array(256);
  for (let n = 0; n < 256; n++) {
    let c = n;
    for (let k = 0; k < 8; k++) c = c & 1 ? 0xedb88320 ^ (c >>> 1) : c >>> 1;
    t[n] = c >>> 0;
  }
  return t;
}

/** CRC32/IEEE（PNG 块校验用）。 */
export function crc32(bytes: Uint8Array): number {
  let c = 0xffffffff;
  for (let i = 0; i < bytes.length; i++) c = CRC_TABLE[(c ^ bytes[i]) & 0xff] ^ (c >>> 8);
  return (c ^ 0xffffffff) >>> 0;
}

function be32(n: number): Uint8Array {
  return new Uint8Array([(n >>> 24) & 0xff, (n >>> 16) & 0xff, (n >>> 8) & 0xff, n & 0xff]);
}

function isPng(data: Uint8Array): boolean {
  if (data.length < 8) return false;
  for (let i = 0; i < 8; i++) if (data[i] !== PNG_SIG[i]) return false;
  return true;
}

/** 构造一个 tEXt 块：length(4) + "tEXt"(4) + keyword\0text + CRC(4)。 */
function textChunk(keyword: string, text: string): Uint8Array {
  const kw = new TextEncoder().encode(keyword);
  const val = new TextEncoder().encode(text);
  const data = new Uint8Array(kw.length + 1 + val.length);
  data.set(kw, 0);
  data[kw.length] = 0;
  data.set(val, kw.length + 1);
  const type = new TextEncoder().encode('tEXt');
  const crcInput = new Uint8Array(type.length + data.length);
  crcInput.set(type, 0);
  crcInput.set(data, type.length);
  const out = new Uint8Array(4 + type.length + data.length + 4);
  out.set(be32(data.length), 0);
  out.set(type, 4);
  out.set(data, 8);
  out.set(be32(crc32(crcInput)), out.length - 4);
  return out;
}

/**
 * 把打点记录写进 PNG（在 IHDR 后插入若干 tEXt 块）。
 * 非 PNG 输入原样返回（不破坏数据）；无有效记录原样返回。
 */
export function injectGeotag(png: Uint8Array, record: GeotagRecord | null): Uint8Array {
  if (record === null || !isPng(png)) return png;
  // 第一个块是 IHDR：签名 8 + 长度 4 + 类型 4
  const ihdrEnd = 8 + 4 + 4 + 13 + 4;
  if (png.length < ihdrEnd) return png;
  const chunks = toTextPairs(record).map(([k, v]) => textChunk(k, v));
  const extra = chunks.reduce((sum, c) => sum + c.length, 0);
  const out = new Uint8Array(png.length + extra);
  out.set(png.subarray(0, ihdrEnd), 0);
  let off = ihdrEnd;
  for (const c of chunks) {
    out.set(c, off);
    off += c.length;
  }
  out.set(png.subarray(ihdrEnd), off);
  return out;
}

/** 读出 PNG 中所有 tEXt 块（用于验证 / 文件管理回读）。 */
export function readPngText(png: Uint8Array): Record<string, string> {
  const result: Record<string, string> = {};
  if (!isPng(png)) return result;
  let off = 8;
  const dec = new TextDecoder();
  while (off + 8 <= png.length) {
    const len = ((png[off] << 24) | (png[off + 1] << 16) | (png[off + 2] << 8) | png[off + 3]) >>> 0;
    const type = dec.decode(png.subarray(off + 4, off + 8));
    if (len > png.length - off - 12) break;
    if (type === 'tEXt') {
      const body = png.subarray(off + 8, off + 8 + len);
      const zero = body.indexOf(0);
      if (zero > 0) {
        result[dec.decode(body.subarray(0, zero))] = dec.decode(body.subarray(zero + 1));
      }
    }
    off += 12 + len;
    if (type === 'IEND') break;
  }
  return result;
}
