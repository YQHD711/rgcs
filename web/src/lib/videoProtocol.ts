/**
 * 视频数据面协议解析（/video/ws，二进制消息，小端）。
 *
 * 线上布局（每条 WebSocket 二进制消息 = 16 字节头 + payload）：
 *   [0..2]  'D','V'（magic）
 *   [2]     version = 1
 *   [3]     kind：1 = config，2 = frame，3 = audio
 *   [4]     flags：frame 的 bit0 = keyframe；audio 的 bit0 = 0 为 PCMU/1 为 PCMA；
 *                  config 必须为 0，其余位保留为 0
 *   [5..8]  reserved（忽略，向前兼容）
 *   [8..16] timestamp_us，u64 小端（config 为 0；audio 为 8 kHz 时间戳换算的微秒）
 *
 * config payload：u16 codec_len + codec ASCII + u16 desc_len + AVCDecoderConfigurationRecord/HEVCDecoderConfigurationRecord
 * frame  payload：AVCC 访问单元（4 字节大端长度前缀的 NAL 序列）
 * audio  payload：G.711 编码字节流（每字节一个 8 kHz 采样）
 *
 * 解析函数是纯函数：坏包一律返回 null，不抛异常；返回的 Uint8Array 是输入的子视图（零拷贝），
 * 需要长期持有的调用方（如 WebCodecs 的 description）自己拷贝一份。
 */

/** 帧头魔数：字节 0/1 写 'D' 'V' */
export const VIDEO_MAGIC_0 = 0x44; // 'D'
export const VIDEO_MAGIC_1 = 0x56; // 'V'
export const VIDEO_VERSION = 1;
export const VIDEO_HEADER_LEN = 16;
export const VIDEO_KIND_CONFIG = 1;
export const VIDEO_KIND_FRAME = 2;
export const VIDEO_KIND_AUDIO = 3;
/** frame flags 的 bit0：关键帧 */
export const VIDEO_FLAG_KEYFRAME = 0x01;
/** audio flags 的 bit0：1 = PCMA(A-law)，0 = PCMU(μ-law) */
export const VIDEO_AUDIO_PCMA = 0x01;

export type VideoPacket =
  | { kind: 'config'; codec: string; description: Uint8Array }
  | { kind: 'frame'; keyframe: boolean; timestampUs: number; data: Uint8Array }
  | { kind: 'audio'; pcma: boolean; timestampUs: number; data: Uint8Array };

/** 把 ArrayBuffer / Uint8Array / DataView 统一成覆盖同一段字节的 Uint8Array 视图（尊重 byteOffset） */
function asBytes(input: ArrayBuffer | Uint8Array | DataView): Uint8Array {
  if (ArrayBuffer.isView(input)) {
    return new Uint8Array(input.buffer, input.byteOffset, input.byteLength);
  }
  return new Uint8Array(input);
}

/** 把 codec 字节解码成 ASCII 字符串；出现非可打印字符返回 null（避免把二进制垃圾当 codec 交给 WebCodecs） */
function asciiOf(bytes: Uint8Array, start: number, end: number): string | null {
  let s = '';
  for (let i = start; i < end; i++) {
    const b = bytes[i]!;
    if (b < 0x21 || b > 0x7e) return null;
    s += String.fromCharCode(b);
  }
  return s;
}

/**
 * 解析一条视频二进制消息。
 *
 * 校验顺序：魔数 → 版本 → 头长度 → kind → flags → 时间戳安全范围 → payload 边界。
 * 任何一项不满足返回 null；绝不越界读取。
 */
export function parseVideoPacket(input: ArrayBuffer | Uint8Array | DataView): VideoPacket | null {
  const bytes = asBytes(input);
  const len = bytes.length;
  if (len < VIDEO_HEADER_LEN) return null;
  if (bytes[0] !== VIDEO_MAGIC_0 || bytes[1] !== VIDEO_MAGIC_1) return null;
  if (bytes[2] !== VIDEO_VERSION) return null;

  const kind = bytes[3]!;
  const flags = bytes[4]!;
  const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
  const tsBig = view.getBigUint64(8, true);
  // u64 → number：超过 2^53-1 的时间戳用 number 表示会静默丢精度，宁可丢弃这一包
  if (tsBig > BigInt(Number.MAX_SAFE_INTEGER)) return null;
  const timestampUs = Number(tsBig);

  if (kind === VIDEO_KIND_CONFIG) {
    if (flags !== 0) return null;
    if (tsBig !== 0n) return null;
    // payload 至少要能放下 codec_len(2)
    let off = VIDEO_HEADER_LEN;
    if (off + 2 > len) return null;
    const codecLen = view.getUint16(off, true);
    off += 2;
    if (codecLen === 0 || off + codecLen > len) return null;
    const codec = asciiOf(bytes, off, off + codecLen);
    if (codec === null) return null;
    off += codecLen;
    if (off + 2 > len) return null;
    const descLen = view.getUint16(off, true);
    off += 2;
    if (off + descLen > len) return null;
    // 协议里 payload 恰好就是这两段；尾随多余字节说明流错位，拒绝
    if (off + descLen !== len) return null;
    const description = bytes.subarray(off, off + descLen);
    return { kind: 'config', codec, description };
  }

  if (kind === VIDEO_KIND_FRAME) {
    // 除 bit0（keyframe）外的 flags 都是保留位，当前版本必须为 0
    if ((flags & ~VIDEO_FLAG_KEYFRAME) !== 0) return null;
    if (len === VIDEO_HEADER_LEN) return null; // 空访问单元不是合法帧
    const data = bytes.subarray(VIDEO_HEADER_LEN);
    return { kind: 'frame', keyframe: (flags & VIDEO_FLAG_KEYFRAME) !== 0, timestampUs, data };
  }

  if (kind === VIDEO_KIND_AUDIO) {
    // 除 bit0（PCMA）外的 flags 都是保留位
    if ((flags & ~VIDEO_AUDIO_PCMA) !== 0) return null;
    if (len === VIDEO_HEADER_LEN) return null; // 空音频包非法
    const data = bytes.subarray(VIDEO_HEADER_LEN);
    return { kind: 'audio', pcma: (flags & VIDEO_AUDIO_PCMA) !== 0, timestampUs, data };
  }

  return null;
}
