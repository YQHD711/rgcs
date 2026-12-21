/**
 * 视频功能单测（node --test scripts/test-video.mjs，随 pnpm test 一起跑）。
 *
 * 覆盖两块纯逻辑：
 *  1) lib/videoProtocol.ts：/video/ws 二进制头 + config/frame payload 的解析与边界保护；
 *  2) studio/videoFeed.ts：video.state 摄入、控制帧发送、可用性检查与失败路径。
 * WebCodecs / DOM 播放部分（VideoPanel）留给 pnpm check 与浏览器验收。
 */
import test, { beforeEach } from 'node:test';
import assert from 'node:assert/strict';

import {
  VIDEO_HEADER_LEN,
  VIDEO_KIND_CONFIG,
  VIDEO_KIND_FRAME,
  VIDEO_VERSION,
  parseVideoPacket
} from '../src/lib/videoProtocol.ts';
import {
  ingestVideoFrame,
  requestVideoConfigure,
  requestVideoGet,
  setVideoAvailable,
  setVideoTransport,
  videoState
} from '../src/studio/videoFeed.ts';
import { parseControlFrame } from '../src/lib/decode.ts';

const enc = new TextEncoder();
/** 一份形状像 AVCDecoderConfigurationRecord 的样本（内容对解析器透明，只用于比对字节） */
const AVC_C = new Uint8Array([
  0x01, 0x42, 0xe0, 0x1f, 0xff, 0xe1, 0x00, 0x04, 0x67, 0x42, 0xe0, 0x1f, 0x01, 0x00, 0x04, 0x68, 0xce
]);
/** AVCC 访问单元：两个 4 字节大端长度前缀的 NAL */
const AVCC = new Uint8Array([0x00, 0x00, 0x00, 0x03, 0x65, 0x88, 0x84, 0x00, 0x00, 0x00, 0x02, 0x41, 0x9a]);

function makeHeader(kind, { flags = 0, timestamp = 0n, version = VIDEO_VERSION } = {}) {
  const head = new Uint8Array(VIDEO_HEADER_LEN);
  const dv = new DataView(head.buffer);
  head[0] = 0x44; // 'D'
  head[1] = 0x56; // 'V'
  head[2] = version;
  head[3] = kind;
  head[4] = flags;
  dv.setBigUint64(8, BigInt(timestamp), true);
  return head;
}

function concat(...parts) {
  const out = new Uint8Array(parts.reduce((n, p) => n + p.length, 0));
  let off = 0;
  for (const p of parts) {
    out.set(p, off);
    off += p.length;
  }
  return out;
}

function makeConfig(codec = 'avc1.42E01F', desc = AVC_C, opts = {}) {
  const codecBytes = typeof codec === 'string' ? enc.encode(codec) : codec;
  const cl = new Uint8Array(2);
  new DataView(cl.buffer).setUint16(0, codecBytes.length, true);
  const dl = new Uint8Array(2);
  new DataView(dl.buffer).setUint16(0, desc.length, true);
  return concat(makeHeader(VIDEO_KIND_CONFIG, opts), cl, codecBytes, dl, desc);
}

function makeFrame(data = AVCC, opts = {}) {
  const flags = opts.flags ?? (opts.keyframe ? 0x01 : 0x00);
  return concat(makeHeader(VIDEO_KIND_FRAME, { ...opts, flags }), data);
}

// ---------------------------------------------------------------------------
// videoProtocol：解析
// ---------------------------------------------------------------------------

test('config：解析 codec 与 AVCC description（小端 u16 长度、ASCII codec）', () => {
  const p = parseVideoPacket(makeConfig('avc1.42E01F', AVC_C));
  assert.ok(p !== null);
  assert.equal(p.kind, 'config');
  assert.equal(p.codec, 'avc1.42E01F');
  assert.ok(p.description instanceof Uint8Array);
  assert.deepEqual(Array.from(p.description), Array.from(AVC_C));
});

test('config：H.265 hvc1 codec 字符串原样透传给 WebCodecs', () => {
  const hvcC = new Uint8Array([1, 1, 0, 0, 0, 6, 0, 0, 0, 0, 0, 0, 120]);
  const p = parseVideoPacket(makeConfig('hvc1.1.6.L120.B0', hvcC));
  assert.ok(p !== null);
  assert.equal(p.kind, 'config');
  assert.equal(p.codec, 'hvc1.1.6.L120.B0');
  assert.deepEqual(Array.from(p.description), Array.from(hvcC));
});

test('config：description 长度边界（0 字节与超长）', () => {
  const empty = parseVideoPacket(makeConfig('avc1.42E01F', new Uint8Array(0)));
  assert.ok(empty !== null);
  assert.equal(empty.kind, 'config');
  assert.equal(empty.description.length, 0);
  const desc = new Uint8Array(512).fill(0xab);
  const ok = parseVideoPacket(makeConfig('avc1.640028', desc));
  assert.ok(ok !== null && ok.kind === 'config');
  assert.equal(ok.description.length, 512);
  assert.equal(ok.description[511], 0xab);
});

test('frame：keyframe 标志（bit0）映射 type，delta 非关键帧', () => {
  const key = parseVideoPacket(makeFrame(AVCC, { keyframe: true, timestamp: 1000n }));
  assert.ok(key !== null);
  assert.equal(key.kind, 'frame');
  assert.equal(key.keyframe, true);
  assert.equal(key.timestampUs, 1000);
  assert.deepEqual(Array.from(key.data), Array.from(AVCC));
  const delta = parseVideoPacket(makeFrame(AVCC, { keyframe: false, timestamp: 42000n }));
  assert.ok(delta !== null);
  assert.equal(delta.kind, 'frame');
  assert.equal(delta.keyframe, false);
  assert.equal(delta.timestampUs, 42000);
  // flags 里除 bit0 外的位全是保留位：置位必须整包拒绝
  for (const flags of [0x02, 0x03, 0x80, 0xff]) {
    assert.equal(parseVideoPacket(makeFrame(AVCC, { flags, timestamp: 1000n })), null, 'flags=' + flags);
  }
});

test('frame：timestamp_us 为 u64 小端（多字节进位正确）', () => {
  // 0x00112233445566 = 18838586676582，按小端写入头后 8 字节应为 66 55 44 33 22 11 00 00
  const packet = makeFrame(AVCC, { keyframe: true, timestamp: 0x00112233445566n });
  assert.equal(packet[8], 0x66);
  assert.equal(packet[9], 0x55);
  assert.equal(packet[10], 0x44);
  assert.equal(packet[11], 0x33);
  assert.equal(packet[12], 0x22);
  assert.equal(packet[13], 0x11);
  assert.equal(packet[14], 0x00);
  assert.equal(packet[15], 0x00);
  const p = parseVideoPacket(packet);
  assert.ok(p !== null && p.kind === 'frame');
  assert.equal(p.timestampUs, 18838586676582);
  // 1.7e15 量级（微秒级真实时间戳）在 2^53 内，精确还原
  const real = 1700000000123456n;
  const p2 = parseVideoPacket(makeFrame(AVCC, { timestamp: real }));
  assert.ok(p2 !== null && p2.kind === 'frame');
  assert.equal(p2.timestampUs, Number(real));
  // 2^53-1 仍可安全表示
  const max = parseVideoPacket(makeFrame(AVCC, { timestamp: Number.MAX_SAFE_INTEGER }));
  assert.ok(max !== null && max.kind === 'frame');
  assert.equal(max.timestampUs, Number.MAX_SAFE_INTEGER);
});

test('frame：时间戳超过 2^53-1 返回 null（不丢精度冒充合法值）', () => {
  assert.equal(parseVideoPacket(makeFrame(AVCC, { timestamp: 2n ** 53n })), null);
  assert.equal(parseVideoPacket(makeFrame(AVCC, { timestamp: 0xffffffffffffffffn })), null);
});

test('输入形态：ArrayBuffer / Uint8Array / DataView 等价，并尊重子视图 byteOffset', () => {
  const packet = makeFrame(AVCC, { keyframe: true, timestamp: 777n });
  const a = parseVideoPacket(packet);
  const b = parseVideoPacket(packet.slice().buffer);
  assert.deepEqual(a, b);
  // 把包嵌进更大 buffer 的中间：尾随垃圾与头部的 'DV' 干扰都不能影响
  const padded = new Uint8Array(packet.length + 11);
  padded.fill(0xee);
  padded.set(packet, 7);
  const view = padded.subarray(7, 7 + packet.length);
  for (const input of [view, new DataView(padded.buffer, 7, packet.length)]) {
    const p = parseVideoPacket(input);
    assert.ok(p !== null && p.kind === 'frame');
    assert.equal(p.timestampUs, 777);
    assert.deepEqual(Array.from(p.data), Array.from(AVCC));
  }
  // 从错位处开始读（把填充字节当魔数）必须失败
  assert.equal(parseVideoPacket(view.subarray(1)), null);
});

test('头部校验：长度不足 16 字节 / 空 buffer 一律 null', () => {
  for (const n of [0, 1, 2, 3, 4, 8, 15]) {
    assert.equal(parseVideoPacket(new Uint8Array(n)), null, 'len=' + n);
    const head = makeFrame(AVCC, { keyframe: true, timestamp: 5n }).slice(0, n);
    assert.equal(parseVideoPacket(head), null, 'truncated len=' + n);
  }
  assert.equal(parseVideoPacket(new ArrayBuffer(0)), null);
});

test('头部校验：magic 必须是 D,V；version 必须是 1', () => {
  const badD = makeFrame(AVCC, { timestamp: 1n });
  badD[0] = 0x45; // 'E'
  assert.equal(parseVideoPacket(badD), null);
  const badV = makeFrame(AVCC, { timestamp: 1n });
  badV[1] = 0x44;
  assert.equal(parseVideoPacket(badV), null);
  for (const version of [0, 2, 0xff]) {
    assert.equal(parseVideoPacket(makeFrame(AVCC, { timestamp: 1n, version })), null, 'version=' + version);
    assert.equal(parseVideoPacket(makeConfig('avc1.42E01F', AVC_C, { version })), null, 'config version=' + version);
  }
});

test('kind：只接受 1=config / 2=frame / 3=audio；未知 kind 返回 null', () => {
  // kind=3 是合法的音频帧（见 test-audio.mjs），这里只测真正未知的 kind。
  for (const kind of [0, 4, 0x7f, 0xff]) {
    const bad = makeFrame(AVCC, { timestamp: 1n });
    bad[3] = kind;
    assert.equal(parseVideoPacket(bad), null, 'kind=' + kind);
  }
});

test('config：flags 非 0 或 timestamp 非 0 拒绝；reserved 字节忽略', () => {
  assert.equal(parseVideoPacket(makeConfig('avc1.42E01F', AVC_C, { flags: 0x01 })), null);
  assert.equal(parseVideoPacket(makeConfig('avc1.42E01F', AVC_C, { flags: 0x80 })), null);
  assert.equal(parseVideoPacket(makeConfig('avc1.42E01F', AVC_C, { timestamp: 1n })), null);
  // reserved [5..8] 当前为 0；解析器向前兼容不因非零 reserved 丢弃
  const packet = makeFrame(AVCC, { keyframe: true, timestamp: 9n });
  packet[5] = 0xaa;
  packet[6] = 0xbb;
  packet[7] = 0xcc;
  const p = parseVideoPacket(packet);
  assert.ok(p !== null && p.kind === 'frame');
  assert.equal(p.keyframe, true);
  assert.equal(p.timestampUs, 9);
});

test('config：codec_len/desc_len 越界、负数编码、缺字段、尾随字节都返回 null', () => {
  const good = makeConfig('avc1.42E01F', AVC_C);
  const dv = () => new DataView(good.buffer);
  // codec_len 超出剩余字节
  {
    const p = good.slice();
    new DataView(p.buffer).setUint16(16, p.length, true);
    assert.equal(parseVideoPacket(p), null);
  }
  // codec_len 写成 int16 负数 -1 → 读成 65535 → 越界
  {
    const p = good.slice();
    new DataView(p.buffer).setInt16(16, -1, true);
    assert.equal(parseVideoPacket(p), null);
  }
  // codec_len 多读 1 字节（吃进描述长度字段）：先撞非打印 ASCII，后续边界也不成立
  {
    const p = good.slice();
    new DataView(p.buffer).setUint16(16, 'avc1.42E01F'.length + 1, true);
    assert.equal(parseVideoPacket(p), null);
  }
  // desc_len 越界：原始值 +1
  {
    const p = good.slice();
    const descLenOff = 16 + 2 + 'avc1.42E01F'.length;
    assert.equal(dv().getUint16(descLenOff, true), AVC_C.length);
    new DataView(p.buffer).setUint16(descLenOff, AVC_C.length + 1, true);
    assert.equal(parseVideoPacket(p), null);
  }
  // desc_len 写成 int16 负数 -1 → 65535 → 越界
  {
    const p = good.slice();
    new DataView(p.buffer).setInt16(16 + 2 + 'avc1.42E01F'.length, -1, true);
    assert.equal(parseVideoPacket(p), null);
  }
  // codec 长度字段本身被截断（只有 1 个字节可读）
  {
    const p = good.slice(0, 17);
    assert.equal(parseVideoPacket(p), null);
  }
  // codec 完整但 desc_len 字段缺失（长度字节没有）
  {
    const p = good.slice(0, 16 + 2 + 'avc1.42E01F'.length + 1);
    assert.equal(parseVideoPacket(p), null);
  }
  // description 短 1 字节
  {
    assert.equal(parseVideoPacket(good.slice(0, good.length - 1)), null);
  }
  // 尾随多余字节：协议 payload 恰好是两段，拒绝错位数据
  {
    const extra = concat(good, new Uint8Array([0x00]));
    assert.equal(parseVideoPacket(extra), null);
  }
  // 空 codec
  {
    const p = makeConfig('', AVC_C);
    assert.equal(parseVideoPacket(p), null);
  }
  // codec 不是可打印 ASCII（控制字符/高位字节）
  {
    assert.equal(parseVideoPacket(makeConfig(new Uint8Array([0x61, 0x00, 0x62]), AVC_C)), null);
    assert.equal(parseVideoPacket(makeConfig(new Uint8Array([0xff, 0xfe]), AVC_C)), null);
  }
});

test('frame：空访问单元 / 仅头无 payload 拒绝；data 为 AVCC 原始字节零改动', () => {
  assert.equal(parseVideoPacket(makeHeader(VIDEO_KIND_FRAME, { flags: 0x01, timestamp: 1n })), null);
  const one = new Uint8Array([0xde, 0xad, 0xbe, 0xef]);
  const p = parseVideoPacket(makeFrame(one, { keyframe: false, timestamp: 0n }));
  assert.ok(p !== null && p.kind === 'frame');
  assert.equal(p.keyframe, false);
  assert.equal(p.timestampUs, 0);
  assert.deepEqual(Array.from(p.data), Array.from(one));
});

test('parseControlFrame：video.state 类型守卫（枚举、默认值、未知类型）', () => {
  const f = parseControlFrame(
    JSON.stringify({
      type: 'video.state',
      state: 'streaming',
      detail: 'rtsp://***@192.168.1.10/live 1280x720',
      codec: 'avc1.42E01F',
      width: 1280,
      height: 720
    })
  );
  assert.deepEqual(f, {
    type: 'video.state',
    state: 'streaming',
    detail: 'rtsp://***@192.168.1.10/live 1280x720',
    codec: 'avc1.42E01F',
    width: 1280,
    height: 720
  });
  // 字段缺失/类型不对：降级默认值，不抛异常
  assert.deepEqual(parseControlFrame('{"type":"video.state","state":"connecting","width":"oops"}'), {
    type: 'video.state',
    state: 'connecting',
    detail: '',
    codec: '',
    width: 0,
    height: 0
  });
  // 未知 state 降级 idle
  const odd = parseControlFrame(JSON.stringify({ type: 'video.state', state: 'bogus' }));
  assert.equal(odd.type, 'video.state');
  assert.equal(odd.state, 'idle');
});

// ---------------------------------------------------------------------------
// videoFeed：状态摄入 / 请求发送 / 可用性与失败路径
// ---------------------------------------------------------------------------

function resetFeed() {
  setVideoTransport(null);
  videoState.state = 'idle';
  videoState.detail = '';
  videoState.codec = '';
  videoState.width = 0;
  videoState.height = 0;
  videoState.available = false;
  videoState.error = '';
}

beforeEach(resetFeed);

test('ingestVideoFrame：video.state 写入状态并返回 true；未知类型返回 false 且不改状态', () => {
  ingestVideoFrame({ type: 'status', state: 'streaming' });
  assert.equal(videoState.state, 'idle');
  const ok = ingestVideoFrame({
    type: 'video.state',
    state: 'streaming',
    detail: '已连接 rtsp://***@cam/live',
    codec: 'avc1.42E01F',
    width: 1280,
    height: 720
  });
  assert.equal(ok, true);
  assert.equal(videoState.state, 'streaming');
  assert.equal(videoState.detail, '已连接 rtsp://***@cam/live');
  assert.equal(videoState.codec, 'avc1.42E01F');
  assert.equal(videoState.width, 1280);
  assert.equal(videoState.height, 720);
  // 到达状态帧不应擅自把页面可用性改掉（可用性只跟页面 WS 有关）
  assert.equal(videoState.available, false);
  assert.equal(ingestVideoFrame({ type: 'hello' }), false);
  assert.equal(videoState.state, 'streaming');
});

test('ingestVideoFrame：覆盖全部合法枚举；缺省字段与非法字段防御式降级', () => {
  for (const st of ['idle', 'connecting', 'streaming', 'error', 'unsupported']) {
    assert.equal(ingestVideoFrame({ type: 'video.state', state: st }), true);
    assert.equal(videoState.state, st);
    assert.equal(videoState.detail, '');
    assert.equal(videoState.codec, '');
    assert.equal(videoState.width, 0);
    assert.equal(videoState.height, 0);
  }
  ingestVideoFrame({
    type: 'video.state',
    state: 'error',
    detail: '拉流超时',
    codec: 42,
    width: -10,
    height: Number.NaN
  });
  assert.equal(videoState.state, 'error');
  assert.equal(videoState.detail, '拉流超时');
  assert.equal(videoState.codec, '');
  assert.equal(videoState.width, 0);
  assert.equal(videoState.height, 0);
  ingestVideoFrame({ type: 'video.state', state: 'not-a-state', width: 640.4, height: 360.6 });
  assert.equal(videoState.state, 'idle');
  assert.equal(videoState.width, 640);
  assert.equal(videoState.height, 361);
});

test('setVideoAvailable：切换可用性；断开时清掉旧的本地错误', () => {
  assert.equal(videoState.available, false);
  setVideoAvailable(true);
  assert.equal(videoState.available, true);
  videoState.error = '上一条发送失败';
  setVideoAvailable(false);
  assert.equal(videoState.available, false);
  assert.equal(videoState.error, '');
});

test('无 transport / 不可用：请求返回 false，给出友好错误，不抛异常', () => {
  assert.equal(requestVideoGet(), false);
  assert.equal(videoState.error, '未连接：无法发送视频控制指令');
  assert.equal(requestVideoConfigure('rtsp://cam/live'), false);
  assert.equal(videoState.error, '未连接：无法发送视频控制指令');
  let calls = 0;
  setVideoTransport(() => {
    calls++;
    return true;
  });
  // transport 已绑定但页面 WS 未连上：可用性检查必须先拦住
  assert.equal(requestVideoConfigure('rtsp://cam/live'), false);
  assert.equal(requestVideoGet(), false);
  assert.equal(calls, 0);
  assert.equal(videoState.error, '连接不可用：视频控制指令未发送');
  // 失败不臆造状态：仍由服务端广播决定
  assert.equal(videoState.state, 'idle');
});

test('可用时：video.configure 发 trim 后的 url；空串/空白发送停止（url:""）；video.get 请求状态', () => {
  setVideoAvailable(true);
  const sent = [];
  setVideoTransport((text) => {
    sent.push(text);
    return true;
  });
  assert.equal(requestVideoConfigure('  rtsp://user:secret@192.168.1.10:554/live  '), true);
  assert.equal(videoState.error, '');
  assert.equal(requestVideoGet(), true);
  assert.equal(requestVideoConfigure(''), true); // 断开：空串 = 停止
  assert.equal(requestVideoConfigure('   '), true);
  assert.equal(sent.length, 4);
  assert.deepEqual(JSON.parse(sent[0]), { type: 'video.configure', url: 'rtsp://user:secret@192.168.1.10:554/live' });
  assert.deepEqual(JSON.parse(sent[1]), { type: 'video.get' });
  assert.deepEqual(JSON.parse(sent[2]), { type: 'video.configure', url: '' });
  assert.deepEqual(JSON.parse(sent[3]), { type: 'video.configure', url: '' });
  // 发送请求本身不依赖响应、不猜服务端状态
  assert.equal(videoState.state, 'idle');
});

test('transport 返回 false 或抛异常：请求失败并给出错误，不残留成功假象', () => {
  setVideoAvailable(true);
  setVideoTransport(() => false);
  assert.equal(requestVideoConfigure('rtsp://cam/live'), false);
  assert.equal(videoState.error, '连接不可用：视频控制指令未发送');
  assert.equal(requestVideoGet(), false);
  assert.equal(videoState.error, '连接不可用：视频控制指令未发送');
  setVideoTransport(() => {
    throw new Error('socket closed');
  });
  assert.equal(requestVideoGet(), false);
  assert.equal(videoState.error, '连接不可用：视频控制指令未发送');
  // 之后恢复成功发送：错误清除
  setVideoTransport(() => true);
  assert.equal(requestVideoGet(), true);
  assert.equal(videoState.error, '');
  // 解绑 transport 回到未连接文案
  setVideoTransport(null);
  assert.equal(requestVideoConfigure('rtsp://cam/live'), false);
  assert.equal(videoState.error, '未连接：无法发送视频控制指令');
});

test('状态广播与本地发送错误互不覆盖：video.state 不清空本地 error；发送成功不清空服务端状态', () => {
  setVideoAvailable(true);
  setVideoTransport(() => true);
  ingestVideoFrame({
    type: 'video.state',
    state: 'streaming',
    detail: 'live',
    codec: 'avc1.42E01F',
    width: 1280,
    height: 720
  });
  videoState.error = '本地旧错误';
  ingestVideoFrame({ type: 'video.state', state: 'error', detail: 'RTSP 401' });
  assert.equal(videoState.state, 'error');
  assert.equal(videoState.detail, 'RTSP 401');
  assert.equal(videoState.codec, ''); // 新帧不带 codec 时清空旧值，避免显示过期编码器
  assert.equal(videoState.error, '本地旧错误');
  ingestVideoFrame({ type: 'video.state', state: 'streaming', detail: 'live', codec: 'avc1.42E01F' });
  assert.equal(requestVideoGet(), true);
  assert.equal(videoState.error, '');
  assert.equal(videoState.state, 'streaming');
  assert.equal(videoState.codec, 'avc1.42E01F');
});
