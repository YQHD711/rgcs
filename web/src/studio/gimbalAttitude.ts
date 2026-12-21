/**
 * 云台姿态回读的纯逻辑：四元数 → 欧拉角 + raw 帧字段提取。
 *
 * 数据源是 raw 通道的 GIMBAL_DEVICE_ATTITUDE_STATUS(285)，字段 q=[w,x,y,z]。
 * 只做"给飞手一个可读姿态"的常规 ZYX 转换，不用于导航/控制计算。
 * 抽成独立模块是为了可单测（CameraPanel 里的 Svelte 函数不好直接 import）。
 */
import type { RawFrame } from '../lib/decode.ts';

export interface GimbalEuler {
  roll: number;
  pitch: number;
  yaw: number;
}

/** 四元数(w,x,y,z) → 欧拉角(度)。含 NaN/长度不对时返回 null。 */
export function quatToEuler(q: readonly number[]): GimbalEuler | null {
  if (q.length < 4 || q.some((x) => !Number.isFinite(x))) return null;
  const w = q[0]!;
  const x = q[1]!;
  const y = q[2]!;
  const z = q[3]!;
  const sinr = 2 * (w * x + y * z);
  const cosr = 1 - 2 * (x * x + y * y);
  const sinp = 2 * (w * y - z * x);
  const siny = 2 * (w * z + x * y);
  const cosy = 1 - 2 * (y * y + z * z);
  const p = Math.abs(sinp) >= 1 ? Math.sign(sinp) * 90 : (Math.asin(sinp) * 180) / Math.PI;
  return {
    roll: (Math.atan2(sinr, cosr) * 180) / Math.PI,
    pitch: p,
    yaw: (Math.atan2(siny, cosy) * 180) / Math.PI
  };
}

/** 从 raw 帧取云台欧拉角；不是姿态帧或 q 非法时返回 null。 */
export function gimbalEulerFromFrame(frame: RawFrame): GimbalEuler | null {
  if (frame.msg !== 'GIMBAL_DEVICE_ATTITUDE_STATUS') return null;
  const q = frame.fields.q;
  if (!Array.isArray(q)) return null;
  return quatToEuler(q.map(Number));
}

export const GIMBAL_ATT_MSG = 'GIMBAL_DEVICE_ATTITUDE_STATUS';
