/**
 * 原生分析作业的前端状态机（proto/analysis.md）。
 *
 * 和 logFeed 分开：日志的请求/响应用的是普通对象 + 面板镜像；分析结果是多次作业、
 * 每工具一个当前作业，所以这里直接用 Svelte rune（.svelte.ts）让工具视图自动刷新。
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
import type { ControlFrame } from '../lib/decode';
import { analysisWindowState } from './analysisWindow.svelte.ts';
import { mergeTimeWindowParams } from './analysisWindow.ts';

export interface AnalysisJobView {
  reqId: string;
  tool: string;
  status: 'running' | 'done' | 'error';
  stage: string;
  pct: number;
  result: Record<string, unknown> | null;
  elapsedMs: number;
  code: string;
  error: string;
  startedAt: number;
}

export const analysisState = $state<{
  /** tool id → 当前（最近一次）作业 reqId */
  current: Record<string, string>;
  jobs: Record<string, AnalysisJobView>;
}>({ current: {}, jobs: {} });

let transport: ((text: string) => boolean) | null = null;
let seq = 0;

// ---------------------------------------------------------------------------
// 辅助（aux）分析作业：PX4 图表弹层的高分辨率按需请求（2026-12 图表放大）
//
// 与主作业完全隔离：
//   * 独立 reqId（`aux-<tool>-...`）与独立 job，只进 analysisState.jobs；
//   * **绝不改 analysisState.current[tool]，也不取消/影响主作业**；
//   * 不套用全局时间框选（analysisWindowState / mergeTimeWindowParams）——调用方显式给
//     time_start_s / time_end_s / max_points；
//   * result/error 帧在更新 job 之后 resolve/reject 对应 Promise；断线 reject；
//   * 完成/取消的旧 aux job 只保留最近 1 个，避免长期积累。
// ---------------------------------------------------------------------------
export interface AuxAnalysisError {
  code: string;
  message: string;
}
export interface AuxAnalysisHandle {
  reqId: string;
  promise: Promise<Record<string, unknown>>;
}
interface AuxPending {
  resolve: (data: Record<string, unknown>) => void;
  reject: (err: AuxAnalysisError) => void;
}
const auxPending = new Map<string, AuxPending>();
/** aux job 的创建顺序（用于清理旧 job；不包含主 job） */
const auxJobIds: string[] = [];
let auxSeq = 0;
/** 已结束的 aux job 最多保留几个（运行中的永远保留，由完成/取消/断线收尾） */
const AUX_KEEP_FINISHED = 1;

function pruneAuxJobs(): void {
  // 清理已不在 jobs 里的 id
  for (let i = auxJobIds.length - 1; i >= 0; i--) {
    if (analysisState.jobs[auxJobIds[i]] === undefined) auxJobIds.splice(i, 1);
  }
  const finished = auxJobIds.filter((id) => {
    const j = analysisState.jobs[id];
    return j !== undefined && j.status !== 'running';
  });
  while (finished.length > AUX_KEEP_FINISHED) {
    const id = finished.shift();
    if (id === undefined) break;
    delete analysisState.jobs[id];
    const at = auxJobIds.indexOf(id);
    if (at >= 0) auxJobIds.splice(at, 1);
  }
}

export function setAnalysisTransport(fn: ((text: string) => boolean) | null): void {
  transport = fn;
  if (fn === null) {
    // 断线：在途作业不会再有结果，明确标红而不是让转圈一直转。
    for (const job of Object.values(analysisState.jobs)) {
      if (job.status === 'running') {
        job.status = 'error';
        job.code = 'disconnected';
        job.error = tr('full.full-studio.analysisFeed.connectionLostAnalysisInterruptedReconnect');
      }
    }
    // 在途 aux 请求：同样 reject，让等待高分辨率的调用方收尾（不影响主作业语义）。
    for (const [id, pending] of [...auxPending]) {
      auxPending.delete(id);
      const job = analysisState.jobs[id];
      pending.reject({
        code: 'disconnected',
        message: job?.error || tr('full.full-studio.analysisFeed.connectionLostAnalysisInterruptedReconnect')
      });
    }
  }
}

export function hasAnalysisTransport(): boolean {
  return transport !== null;
}

function cancelJob(reqId: string): void {
  if (transport !== null) transport(JSON.stringify({ type: 'log.analyze.cancel', req_id: reqId }));
}

/** 取消某工具当前在途的作业（若有）。 */
export function cancelAnalysis(tool: string): void {
  const id = analysisState.current[tool];
  if (!id) return;
  const job = analysisState.jobs[id];
  if (job && job.status === 'running') cancelJob(id);
}

/**
 * 发起一次**辅助**分析（图表放大后的高分辨率按需请求）。
 *
 * - 独立 reqId/job，绝不改 `analysisState.current[tool]`，也不取消主作业；
 * - 显式 params 原样发送（不套全局时间框选）；
 * - 返回的 Promise：result 帧 resolve `data`；error 帧 / 断线 / 发送失败 reject `{code,message}`；
 * - `cancelAuxAnalysis(reqId)` 取消并 reject `{code:'cancelled'}`（不传给主作业）。
 */
export function runAuxAnalysis(tool: string, params: Record<string, unknown> = {}): AuxAnalysisHandle {
  auxSeq += 1;
  const reqId = `aux-${tool}-${Date.now().toString(36)}-${auxSeq}`;
  const job: AnalysisJobView = {
    reqId,
    tool,
    status: 'running',
    get stage() {
      return tr('full.full-studio.analysisFeed.queued');
    },
    pct: 0,
    result: null,
    elapsedMs: 0,
    code: '',
    error: '',
    startedAt: Date.now()
  };
  analysisState.jobs[reqId] = job;
  // 之后一律通过 $state 代理（jv）改 job：raw 对象在 prune 读过 .status 后再直接改不会更新代理缓存。
  const jv = analysisState.jobs[reqId];
  auxJobIds.push(reqId);
  pruneAuxJobs();

  let resolveFn!: (data: Record<string, unknown>) => void;
  let rejectFn!: (err: AuxAnalysisError) => void;
  const promise = new Promise<Record<string, unknown>>((resolve, reject) => {
    resolveFn = resolve;
    rejectFn = reject;
  });
  auxPending.set(reqId, { resolve: resolveFn, reject: rejectFn });

  if (transport === null) {
    jv.status = 'error';
    jv.code = 'disconnected';
    jv.error = tr('full.full-studio.analysisFeed.noConnectionAvailableGcsdNot');
    auxPending.delete(reqId);
    rejectFn({ code: 'disconnected', message: jv.error });
    return { reqId, promise };
  }
  // 注意：不调用 mergeTimeWindowParams —— 高分辨率只需调用方给的显式区间。
  const sent = transport(JSON.stringify({ type: 'log.analyze', req_id: reqId, tool, params }));
  if (!sent) {
    jv.status = 'error';
    jv.code = 'send_failed';
    jv.error = tr('full.full-studio.analysisFeed.failedToSendControlFrame');
    auxPending.delete(reqId);
    rejectFn({ code: 'send_failed', message: jv.error });
  }
  return { reqId, promise };
}

/**
 * 取消一个在途的辅助请求：发 `log.analyze.cancel`，清理 resolver 与 job，并 reject 对应 Promise。
 * 只对 aux reqId 生效（传主作业 reqId 会被忽略，避免误伤主作业 / 主 `cancelAnalysis`）。
 */
export function cancelAuxAnalysis(reqId: string): void {
  if (typeof reqId !== 'string' || reqId === '') return;
  const pending = auxPending.get(reqId);
  const isAux = pending !== undefined || auxJobIds.includes(reqId);
  if (!isAux) return;
  const job = analysisState.jobs[reqId];
  if (job && job.status === 'running') cancelJob(reqId);
  auxPending.delete(reqId);
  if (job) {
    job.status = 'error';
    job.code = 'cancelled';
    job.error = tr('full.full-studio.analysisFeed.cancelled');
    job.stage = tr('full.full-studio.analysisFeed.cancelled');
  }
  // 取消后立即移除 job（迟到帧因 job/resolver 均不存在而静默丢弃）
  delete analysisState.jobs[reqId];
  const at = auxJobIds.indexOf(reqId);
  if (at >= 0) auxJobIds.splice(at, 1);
  if (pending) pending.reject({ code: 'cancelled', message: tr('full.full-studio.analysisFeed.cancelled') });
}

/**
 * 发起一次分析。同一工具先取消旧的在途作业；结果由 `ingestAnalysisFrame` 填入。
 * 返回 reqId（即使发送失败也已建好错误态作业，供视图显示原因）。
 */
export function runAnalysis(tool: string, params: Record<string, unknown> = {}): string {
  const prev = analysisState.current[tool];
  if (prev) {
    const old = analysisState.jobs[prev];
    if (old && old.status === 'running') cancelJob(prev);
  }
  seq += 1;
  const reqId = `${tool}-${Date.now().toString(36)}-${seq}`;
  const job: AnalysisJobView = {
    reqId,
    tool,
    status: 'running',
    get stage() {
      return tr('full.full-studio.analysisFeed.queued');
    },
    pct: 0,
    result: null,
    elapsedMs: 0,
    code: '',
    error: '',
    startedAt: Date.now()
  };
  analysisState.jobs[reqId] = job;
  analysisState.current[tool] = reqId;
  if (transport === null) {
    job.status = 'error';
    job.code = 'disconnected';
    job.error = tr('full.full-studio.analysisFeed.noConnectionAvailableGcsdNot');
    return reqId;
  }
  // 框选区间是全局意图，但只对后端支持时间窗的工具生效；表单里显式填写的时间优先。
  const finalParams = mergeTimeWindowParams(tool, params, analysisWindowState.range, analysisWindowState.enabled);
  if (!transport(JSON.stringify({ type: 'log.analyze', req_id: reqId, tool, params: finalParams }))) {
    job.status = 'error';
    job.code = 'send_failed';
    job.error = tr('full.full-studio.analysisFeed.failedToSendControlFrame');
  }
  return reqId;
}

/** 处理 `log.analyze.*` 帧；是这类帧返回 true（App 的分发链据此提前 return）。 */
export function ingestAnalysisFrame(frame: ControlFrame): boolean {
  switch (frame.type) {
    case 'log.analyze.progress': {
      const job = analysisState.jobs[frame.req_id];
      if (job && job.status === 'running') {
        job.stage = frame.stage;
        job.pct = Math.max(0, Math.min(100, frame.pct));
      }
      return true;
    }
    case 'log.analyze.result': {
      const job = analysisState.jobs[frame.req_id];
      if (job) {
        job.status = 'done';
        job.pct = 100;
        job.stage = tr('full.full-studio.analysisFeed.done');
        job.result = frame.data;
        job.elapsedMs = frame.elapsed_ms;
        job.error = '';
        job.code = '';
      }
      const pending = auxPending.get(frame.req_id);
      if (pending) {
        auxPending.delete(frame.req_id);
        pending.resolve(frame.data);
      }
      pruneAuxJobs();
      return true;
    }
    case 'log.analyze.error': {
      const job = analysisState.jobs[frame.req_id];
      if (job) {
        job.status = 'error';
        job.code = frame.code;
        job.error = frame.message || frame.code;
      }
      const pending = auxPending.get(frame.req_id);
      if (pending) {
        auxPending.delete(frame.req_id);
        pending.reject({ code: frame.code, message: frame.message || frame.code });
      }
      pruneAuxJobs();
      return true;
    }
    default:
      return false;
  }
}

/** 测试/探针用：清空状态。 */
export function resetAnalysisForTest(): void {
  analysisState.current = {};
  analysisState.jobs = {};
  transport = null;
  seq = 0;
  // aux：清空 resolver / job 索引 / 序号（不 reject：测试复位不应产生未处理的 rejection）
  auxPending.clear();
  auxJobIds.length = 0;
  auxSeq = 0;
}
