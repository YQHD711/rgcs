<script lang="ts">
  /**
   * 串口直通 / 电调配置（BLHeli 4way）/ PX4 DShot。
   *
   * 串口直通：MAVLink SERIAL_CONTROL 的 TELEM1/2、GPS1/2、SERIAL0..9 原始字节双向通道。
   * 电调配置（DShot 页）支持三种传输方式，共用同一套 4way 请求与内置 AM32 / BLHeli_S 调参：
   *   - 飞控链路 · ArduPilot：AP_BLHeli 替代协议（BLHeli 4way，经 MAVLink 链路原始字节）；
   *   - 飞控链路 · PX4：SERIAL_CONTROL ESC 通道（设备 20–27），gcsd 把 4way 请求翻译成
   *     BLHeli bootloader 帧经飞控 19200 baud bit-bang 转发；
   *   - 独立串口：本机 COM/tty 直接收发 4way 线缆帧（不经飞控、不占用 MAVLink 链路）。
   * PX4 另有按官方 DShot 文档的按键式电调命令：
   *   * MAV_CMD_CONFIGURE_ACTUATOR(311)：蜂鸣 / 旋向 1、2 / 3D 开关（DShot 驱动自动 save）
   *   * MAVLink shell（SERIAL_CONTROL SHELL）：PX4 ≥ 1.18 的 dshot 模块只有 start / telemetry / stop / status；
   *     旧版（≤ 1.17）另有 esc_info / beep1 / reverse / normal / save 等子命令。面板从 nsh 用法输出识别命令集，
   *     新固件上禁用失效的旧快捷按钮并提示改用 311 / 4way 电调配置。
   */
  import { onMount } from 'svelte';
  import { t, currentLocale } from '../../lib/i18n/lang.svelte';
  import { translate, type MessageKey, type MessageParams } from '../../lib/i18n/translate';
  import { isPx4Now } from '../autopilotStore.svelte';
  import { commandState, isBusy, sendCommand, RESULT_NAMES } from '../commandFeed';
  import { consoleState, requestConsoleClear, requestConsoleExec } from '../consoleFeed';
  import { detectDshotShellCaps, emptyDshotShellCaps, isModernDshotShell, type DshotShellCaps } from '../dshotShell';
  import { acquireParams, getParamValue } from '../paramsFeed';
  import {
    describePx4EscChannel,
    filterPassthroughLog,
    parseSerialPassthroughStatus,
    px4EscChannelOption,
    px4EscChannelShort,
    type Px4EscChannelHint
  } from '../px4EscChannels';
  import { get as readTelemetry, hasSeen as hasSeenField } from '../../state/telemetry';
  import {
    passthroughState,
    requestPassthroughGet,
    requestSerialOpen,
    requestSerialClose,
    requestSerialClear,
    requestSerialSend,
    requestBlheliOpen,
    requestBlheliClose,
    requestBlheliRequest,
    requestEscSerialList,
    requestEscSerialGet,
    requestEscSerialOpen,
    requestEscSerialClose,
    requestEscSerialRequest,
    requestPx4EscGet,
    requestPx4EscOpen,
    requestPx4EscClose,
    requestPx4EscRequest,
    onPassthroughFrame,
    bytesToHex,
    hexToBytes,
    textToBytes,
    decodeRxText,
    formatRxHex,
    type BlheliReplyFrame,
    type PassthroughFrame,
    type SerialPassthroughState
  } from '../passthroughFeed';
  import {
    escChangedFields,
    escFieldChanged,
    escFieldGroups,
    escFieldVisible,
    fieldDisplayValue,
    fieldErrorText,
    fieldRawValue,
    readEscConfigFrom,
    writeEscConfigTo,
    type EscConfigSnapshot,
    type EscFieldDef,
    type EscReply,
    type EscRequestFn
  } from '../escConfig';

  type UiNote = { key: MessageKey; params?: MessageParams };
  type Note = string | UiNote;
  function noteText(n: Note | null | undefined): string {
    if (n == null || n === '') return '';
    return typeof n === 'string' ? n : translate(currentLocale(), n.key, n.params);
  }

  interface SerialSnap {
    available: boolean;
    serial: SerialPassthroughState;
    rxLen: number;
    rxText: string;
    lastTx: string;
    serialError: string;
    serialNotice: string;
    blheliOpen: boolean;
    blheliPending: { id: number; cmd: number; address: number } | null;
    blheliError: string;
    lastReply: BlheliReplyFrame | null;
    info: { protocolVersion: number | null; interfaceName: string; firmware: string };
    escOpen: boolean;
    escSerialOpen: boolean;
    escSerialPort: string;
    escSerialBaud: number;
    escSerialPending: { id: number; cmd: number; address: number } | null;
    escSerialError: string;
    escSerialPorts: { name: string; desc: string; kind: string }[];
    px4EscOpen: boolean;
    px4EscChannel: number;
    px4EscSettling: boolean;
    px4EscPending: { id: number; cmd: number; address: number } | null;
    px4EscError: string;
  }

  const devices = $derived<{ value: number; label: string }[]>([
    { value: 2, label: t('full.full-big-a.pt.dev.gps1') },
    { value: 3, label: t('full.full-big-a.pt.dev.gps2') },
    { value: 0, label: t('full.full-big-a.pt.dev.telem1') },
    { value: 1, label: t('full.full-big-a.pt.dev.telem2') },
    ...Array.from({ length: 10 }, (_, i) => ({
      value: 100 + i,
      label: t('full.full-big-a.pt.dev.serial', { i, dev: 100 + i })
    }))
  ]);

  type Tab = 'serial' | 'dshot';
  type DisplayMode = 'text' | 'hex';
  type SendEncoding = 'text' | 'hex';

  let tab = $state<Tab>('serial');
  let displayMode = $state<DisplayMode>('text');
  let localError = $state<Note>('');
  const px4 = $derived(isPx4Now());

  // ---- PX4 DShot 电调指令 / MAVLink shell ----
  let escMotor = $state(1);
  let propsRemoved = $state(false);
  let shellInput = $state('dshot status');
  let shellText = $state('');
  let shellAvailable = $state(false);
  // 当前 PX4 固件 dshot 模块命令集（从 nsh 用法输出识别；尚未见过用法块时保留旧快捷按钮可用）
  let dshotCaps = $state<DshotShellCaps>(emptyDshotShellCaps());
  const dshotLegacyAvailable = $derived(!dshotCaps.detected || dshotCaps.legacyCommands);
  const dshotEscInfoAvailable = $derived(dshotCaps.detected ? dshotCaps.escInfo : true);
  const dshotModernFw = $derived(isModernDshotShell(dshotCaps));
  let cmdBusy = $state(false);
  let cmdInflight = $state('');
  let cmdLast = $state<{
    command: number;
    label: string;
    result: number;
    done: boolean;
    error: string;
  } | null>(null);
  const escMotorNo = $derived(Math.max(1, Math.min(8, Math.trunc(Number(escMotor) || 1))));

  // ---- 内置电调调参（AM32 / BLHeli_S，经 4way 读/改/写/回读校验）----
  // 传输方式：link = 飞控链路直通（ArduPilot AP_BLHeli / PX4 SERIAL_CONTROL ESC 通道）；
  //           serial = 本机独立串口直连 4way。
  let escTransport = $state<'link' | 'serial'>('link');
  let px4Channel = $state(0);
  // ESC 通道 0..7 = 第 1..8 路 FMU 输出 → 当前电机（按参数缓存计算，不是固定「电调 i+1」）
  let px4ChannelHints = $state<Px4EscChannelHint[]>([]);
  let px4HintSig = '';
  // PX4 直通前提（刷新时从参数缓存与遥测读取）与诊断结果
  let px4PassThruEn = $state<number | null>(null);
  let px4Armed = $state(false);
  let px4Diag = $state<Note>('');
  let px4DiagKind = $state<'ok' | 'warn' | 'unknown' | ''>('');
  let px4DiagBusy = $state(false);
  let px4LogLines = $state<string[]>([]);
  let px4LogNote = $state<Note>('');
  let consoleOk = $state(false);
  function channelHint(ch: number): Px4EscChannelHint {
    return (
      px4ChannelHints[ch] ?? {
        output: t('full.full-big-a.pt.channelOutput', { ch: ch + 1 }),
        motor: null,
        known: false
      }
    );
  }
  let escSerialPort = $state('');
  let escSerialBaud = $state(115200);
  let escSerialDtrReset = $state(false);
  let escChannel = $state(0);
  let escBusy = $state(false);
  let escPropsOff = $state(false);
  let escError = $state<Note>('');
  let escInfo = $state<Note>('');
  let escFieldErr = $state<Record<string, Note>>({});
  let escSnap = $state.raw<EscConfigSnapshot | null>(null);
  let escValues = $state<Record<string, number>>({});
  const escDirty = $derived(escSnap === null ? 0 : escChangedFields(escSnap, escValues).length);
  const escGroups = $derived(
    escSnap === null
      ? []
      : escFieldGroups(escSnap)
          .map((g) => ({
            name: g.name,
            fields: g.fields.filter((f) => escFieldVisible(f, escValues))
          }))
          .filter((g) => g.fields.length > 0)
  );

  // ---- 串口直通表单 ----
  let dev = $state(2);
  let baud = $state(0);
  let ptTimeout = $state(0);
  let exclusive = $state(true);
  let sendInput = $state('');
  let sendEncoding = $state<SendEncoding>('text');
  let lineEnding = $state('\r\n');

  // ---- DShot / BLHeli 表单与扫描 ----
  let scanCount = $state(4);
  let scanning = $state(false);
  let querying = $state(false);
  let rawBusy = $state(false);
  let rawCmd = $state('31');
  let rawAddress = $state('0');
  let rawPayload = $state('');
  let rawTimeout = $state(800);
  interface ScanRow {
    ch: number;
    status: Note;
    id: string;
    error: Note;
  }
  let scanRows = $state<ScanRow[]>([]);

  let snap = $state<SerialSnap>(emptySnap());

  function emptySnap(): SerialSnap {
    return {
      available: false,
      serial: {
        open: false,
        device: 0,
        baud: 0,
        timeoutMs: 0,
        exclusive: true,
        txBytes: 0,
        rxBytes: 0,
        rxFrames: 0
      },
      rxLen: 0,
      rxText: '',
      lastTx: '',
      serialError: '',
      serialNotice: '',
      blheliOpen: false,
      blheliPending: null,
      blheliError: '',
      lastReply: null,
      info: { protocolVersion: null, interfaceName: '', firmware: '' },
      escOpen: false,
      escSerialOpen: false,
      escSerialPort: '',
      escSerialBaud: 115200,
      escSerialPending: null,
      escSerialError: '',
      escSerialPorts: [],
      px4EscOpen: false,
      px4EscChannel: 0,
      px4EscSettling: false,
      px4EscPending: null,
      px4EscError: ''
    };
  }

  // ---- 当前传输方式对应的会话状态 ----
  const px4Link = $derived(px4 && escTransport === 'link');
  const escLinkOpen = $derived(px4 ? snap.px4EscOpen : snap.blheliOpen);
  const escOpen = $derived(escTransport === 'serial' ? snap.escSerialOpen : escLinkOpen);
  const escPending = $derived(
    escTransport === 'serial' ? snap.escSerialPending : px4 ? snap.px4EscPending : snap.blheliPending
  );
  const escErrText = $derived(
    escTransport === 'serial' ? snap.escSerialError : px4 ? snap.px4EscError : snap.blheliError
  );
  // PX4 链路直通绑定单一路 ESC 通道：打开后调参/扫描都用打开时的通道
  const activeChannel = $derived(px4Link ? snap.px4EscChannel : escChannel);

  function escIsOpen(): boolean {
    if (escTransport === 'serial') return passthroughState.escSerial.open;
    if (px4) return passthroughState.px4Esc.open;
    return passthroughState.blheli.open;
  }

  let rxList: number[] = [];
  let wasPx4Settling = false;
  function refresh(): void {
    const rx = passthroughState.rx;
    if (rx !== rxList) rxList = rx;
    const txLog = passthroughState.txLog;
    const wasEscOpen = snap.escOpen;
    const serialOpenNow = passthroughState.escSerial.open;
    const px4OpenNow = passthroughState.px4Esc.open;
    const blheliOpenNow = passthroughState.blheli.open;
    const escOpenNow = escTransport === 'serial' ? serialOpenNow : px4 ? px4OpenNow : blheliOpenNow;
    snap = {
      available: passthroughState.available,
      serial: { ...passthroughState.serial },
      rxLen: rx.length,
      rxText: displayMode === 'text' ? decodeRxText(rx) : formatRxHex(rx),
      lastTx: txLog.length > 0 ? txLog[txLog.length - 1].hex : '',
      serialError: passthroughState.serialError,
      serialNotice: passthroughState.serialNotice,
      blheliOpen: blheliOpenNow,
      blheliPending: passthroughState.blheli.pending ? { ...passthroughState.blheli.pending } : null,
      blheliError: passthroughState.blheliError,
      lastReply: passthroughState.lastReply ? { ...passthroughState.lastReply } : null,
      info: { ...passthroughState.blheliInfo },
      escOpen: escOpenNow,
      escSerialOpen: serialOpenNow,
      escSerialPort: passthroughState.escSerial.port,
      escSerialBaud: passthroughState.escSerial.baud,
      escSerialPending: passthroughState.escSerial.pending ? { ...passthroughState.escSerial.pending } : null,
      escSerialError: passthroughState.escSerial.error,
      escSerialPorts: passthroughState.escSerialPorts.map((p) => ({ ...p })),
      px4EscOpen: px4OpenNow,
      px4EscChannel: passthroughState.px4Esc.channel,
      px4EscSettling: px4OpenNow && passthroughState.px4Esc.settling,
      px4EscPending: passthroughState.px4Esc.pending ? { ...passthroughState.px4Esc.pending } : null,
      px4EscError: passthroughState.px4Esc.error
    };
    px4PassThruEn = getParamValue('PASSTHRU_EN');
    const tv = readTelemetry();
    px4Armed = hasSeenField(36) && tv[36]! > 0.5;
    // 启动等待结束（服务端会在 ready_at 广播 settling:false）→ 自动跑一次 PX4 直通状态诊断
    const settleDone = wasPx4Settling && px4OpenNow && !passthroughState.px4Esc.settling;
    wasPx4Settling = px4OpenNow && passthroughState.px4Esc.settling;
    if (settleDone && px4Link) {
      void runPx4Diag(false);
    }
    // 串口选择框默认值：优先上次成功打开/使用的端口，其次本机枚举到的第一个端口
    if (!serialOpenNow && escSerialPort === '') {
      if (passthroughState.escSerial.port !== '') escSerialPort = passthroughState.escSerial.port;
      else if (passthroughState.escSerialPorts.length > 0) {
        escSerialPort = passthroughState.escSerialPorts[0].name;
      }
    }
    shellText = consoleState.text;
    shellAvailable = consoleState.available;
    consoleOk = consoleState.available;
    {
      const hints: Px4EscChannelHint[] = [];
      const parts: string[] = [];
      for (let i = 0; i < 8; i++) {
        const h = describePx4EscChannel(i, getParamValue);
        hints.push(h);
        parts.push(h.output + ':' + (h.motor ?? ''));
      }
      const sig = parts.join('|');
      if (sig !== px4HintSig) {
        px4HintSig = sig;
        px4ChannelHints = hints;
      }
    }
    if (consoleState.text === '') {
      if (dshotCaps.detected) dshotCaps = emptyDshotShellCaps();
    } else {
      const caps = detectDshotShellCaps(consoleState.text);
      if (
        caps.detected &&
        (!dshotCaps.detected ||
          caps.legacyCommands !== dshotCaps.legacyCommands ||
          caps.escInfo !== dshotCaps.escInfo ||
          caps.status !== dshotCaps.status)
      ) {
        dshotCaps = caps;
      }
    }
    cmdBusy = isBusy();
    cmdInflight = commandState.inFlight?.label ?? '';
    const l = commandState.last;
    cmdLast = l ? { command: l.command, label: l.label, result: l.result, done: l.done, error: l.error } : null;
    if (wasEscOpen && !escOpenNow) {
      escSnap = null;
      escValues = {};
      escFieldErr = {};
      escError = '';
      escInfo = '';
      escPropsOff = false;
      scanRows = [];
      px4Diag = '';
      px4DiagKind = '';
      px4LogLines = [];
      px4LogNote = '';
    }
  }

  function escRequest(): EscRequestFn {
    return async (cmd: number, address: number, payload: Uint8Array, timeoutMs: number): Promise<EscReply> => {
      const r = await sendAndWait(cmd, address, payload, timeoutMs);
      if (r.type === 'blheli.error') {
        return {
          ok: false,
          payload: new Uint8Array(),
          ack: 0,
          ackText: '',
          error: noteText(replyError(r))
        };
      }
      return {
        ok: Boolean(r.ok),
        payload: hexToBytes(r.payloadHex ?? '') ?? new Uint8Array(),
        ack: r.ack ?? 0,
        ackText: r.ackText ?? '',
        error: r.ok ? '' : noteText(replyError(r))
      };
    };
  }

  function escBusyOther(): boolean {
    return scanning || querying || rawBusy || escBusy || escPending !== null || (px4Link && snap.px4EscSettling);
  }

  function hex4(v: number): string {
    return '0x' + v.toString(16).toUpperCase().padStart(4, '0');
  }

  function replySourceLabel(src: string | undefined): string {
    if (src === 'serial') return t('full.full-big-a.pt.replySource.serial');
    if (src === 'px4') return t('full.full-big-a.pt.replySource.px4');
    return t('full.full-big-a.pt.replySource.link');
  }

  function applyEscValue(field: EscFieldDef, raw: number): void {
    escValues = { ...escValues, [field.key]: raw };
    const err = fieldErrorText(field, raw, currentLocale());
    escFieldErr = { ...escFieldErr, [field.key]: err };
    escInfo = '';
  }

  function onEscSelect(field: EscFieldDef, e: Event): void {
    applyEscValue(field, Number((e.currentTarget as HTMLSelectElement).value));
  }

  function onEscNumber(field: EscFieldDef, e: Event): void {
    const input = e.currentTarget as HTMLInputElement;
    const display = Number(input.value);
    if (input.value.trim() === '' || !Number.isFinite(display)) {
      input.value = String(fieldDisplayValue(field, escValues[field.key] ?? 0));
      escFieldErr = { ...escFieldErr, [field.key]: { key: 'full.full-big-a.pt.err.enterNumber' } };
      return;
    }
    const raw = fieldRawValue(field, display);
    const err = fieldErrorText(field, raw, currentLocale());
    if (err !== '') {
      input.value = String(fieldDisplayValue(field, escValues[field.key] ?? 0));
      escFieldErr = { ...escFieldErr, [field.key]: err };
      return;
    }
    applyEscValue(field, raw);
    input.value = String(fieldDisplayValue(field, raw));
  }

  function resetEscEdits(): void {
    if (escSnap === null) return;
    escValues = { ...escSnap.values };
    escFieldErr = {};
    escError = '';
    escInfo = '';
  }

  async function readEscConfig(): Promise<void> {
    if (escBusyOther() || !escIsOpen()) return;
    escError = '';
    escInfo = '';
    escFieldErr = {};
    escBusy = true;
    try {
      const res = await readEscConfigFrom(activeChannel, escRequest(), currentLocale());
      if (res.snapshot === null) {
        escSnap = null;
        escValues = {};
        escError = res.error;
        return;
      }
      escSnap = res.snapshot;
      escValues = { ...res.snapshot.values };
      escInfo = { key: 'full.full-big-a.pt.esc.info.read', params: { name: res.snapshot.displayName } };
    } finally {
      escBusy = false;
      refresh();
    }
  }

  async function saveEscConfig(): Promise<void> {
    if (escSnap === null || escBusyOther() || !escIsOpen()) return;
    if (!escSnap.writable) {
      escError = escSnap.warning || { key: 'full.full-big-a.pt.esc.errNotWritable' };
      return;
    }
    if (!escPropsOff) {
      escError = { key: 'full.full-big-a.pt.esc.errPropsOff' };
      return;
    }
    escError = '';
    escInfo = '';
    escBusy = true;
    try {
      const res = await writeEscConfigTo(escSnap, escValues, escRequest(), currentLocale());
      if (!res.ok) {
        escError = res.error || { key: 'full.full-big-a.pt.esc.errWriteFailed' };
        if (res.needsReread) {
          // 擦页/写入已发出后失败：旧快照不再可信，清空并禁用保存，强制重新读取后再操作
          escSnap = null;
          escValues = {};
          escFieldErr = {};
        }
        return;
      }
      if (res.snapshot !== null) {
        escSnap = res.snapshot;
        escValues = { ...res.snapshot.values };
      }
      escFieldErr = {};
      escInfo =
        res.changedKeys.length === 0
          ? { key: 'full.full-big-a.pt.esc.info.noChanges' }
          : { key: 'full.full-big-a.pt.esc.info.written', params: { count: res.changedKeys.length } };
    } finally {
      escBusy = false;
      refresh();
    }
  }

  /** PX4 电调配置：MAV_CMD_CONFIGURE_ACTUATOR(311)，与执行器面板的旋向按钮同一条命令 */
  function sendPx4Esc(cfg: number, label: string): void {
    if (!propsRemoved) {
      localError = { key: 'full.full-big-a.pt.err.propsOff' };
      return;
    }
    localError = '';
    if (
      !sendCommand(
        311,
        { param1: cfg, param5: escMotorNo },
        label + t('full.full-big-a.pt.sendCommand.motorSuffix', { motor: escMotorNo })
      )
    ) {
      localError = commandState.last?.error || { key: 'full.full-big-a.pt.err.commandNotSent' };
    }
    refresh();
  }

  /** dshot 写入类子命令（beep1 / reverse / normal / save 等）：除只读查询外都视为驱动/持久化电调 */
  function isDshotMutating(cmd: string): boolean {
    const tokens = cmd.trim().toLowerCase().split(/\s+/);
    if (tokens[0] !== 'dshot') return false;
    const sub = tokens[1] ?? '';
    return sub !== '' && sub !== 'status' && sub !== 'esc_info' && sub !== 'help' && sub !== '-h';
  }

  /** 经 MAVLink 终端同一条 SERIAL_CONTROL(SHELL) 通道发送 PX4 nsh 命令 */
  function runShell(cmd?: string): void {
    const c = (cmd ?? shellInput).trim();
    if (c === '') return;
    if (isDshotMutating(c) && !propsRemoved) {
      localError = { key: 'full.full-big-a.pt.err.dshotMutating' };
      refresh();
      return;
    }
    localError = '';
    if (!requestConsoleExec(c)) {
      localError = consoleState.error || { key: 'full.full-big-a.pt.err.shellNotSent' };
    }
    if (cmd === undefined) shellInput = '';
    refresh();
  }

  function shellEsc(cmd: string): void {
    // 旧版 PX4 子命令快捷键（仅 ≤ 1.17 固件有效，新固件按钮已禁用）：
    // 写入类 dshot 快捷命令（beep1 / reverse / normal / save）由 runShell 统一做拆桨联锁；
    // 只读的 dshot esc_info 不要求勾选。
    runShell(cmd + ' -m ' + escMotorNo);
  }

  /** 旧版 dshot 快捷按钮的提示：新固件已移除该子命令时说明替代方式 */
  function legacyShellTitle(name: string, since: string): string {
    if (dshotCaps.detected && !dshotLegacyAvailable) {
      return t('full.full-big-a.pt.shell.removedTitle', { name, since });
    }
    if (!propsRemoved) return t('full.full-big-a.pt.err.propsOff');
    return t('full.full-big-a.pt.shell.legacyTitle', { name });
  }

  const escInfoTitle = $derived(
    !dshotEscInfoAvailable ? t('full.full-big-a.pt.escInfoTitle.removed') : t('full.full-big-a.pt.escInfoTitle.legacy')
  );

  function clearShell(): void {
    requestConsoleClear();
    refresh();
  }

  function cmdResultText(): string {
    if (cmdBusy)
      return t('full.full-big-a.pt.cmd.waiting', {
        inflight: cmdInflight || t('full.full-big-a.pt.cmd.inflightDefault')
      });
    const r = cmdLast;
    if (r === null) return '';
    if (r.error !== '') return t('full.full-big-a.pt.cmd.failed', { error: r.error });
    return t('full.full-big-a.pt.cmd.replied', { label: r.label, result: RESULT_NAMES[r.result] ?? String(r.result) });
  }

  function openSerial(): void {
    localError = '';
    if (!requestSerialOpen(dev, Math.trunc(baud), Math.trunc(ptTimeout), exclusive)) {
      localError = passthroughState.serialError || { key: 'full.full-big-a.pt.err.sendFailed' };
    }
  }

  function closeSerial(): void {
    localError = '';
    requestSerialClose();
  }

  function clearSerial(): void {
    localError = '';
    requestSerialClear();
    refresh();
  }

  function sendSerial(): void {
    localError = '';
    let bytes: Uint8Array | null;
    if (sendEncoding === 'hex') {
      bytes = hexToBytes(sendInput);
      if (bytes === null) {
        localError = { key: 'full.full-big-a.pt.err.hexInvalid' };
        return;
      }
    } else {
      if (sendInput === '' && lineEnding === '') {
        localError = { key: 'full.full-big-a.pt.err.nothingToSend' };
        return;
      }
      bytes = textToBytes(sendInput, lineEnding);
    }
    if (!requestSerialSend(bytes)) {
      localError = passthroughState.serialError || { key: 'full.full-big-a.pt.err.sendFailed' };
    }
    refresh();
  }

  function switchDisplay(mode: DisplayMode): void {
    displayMode = mode;
    refresh();
  }

  /** 切换电调配置的连接方式；切换前先关闭已打开的会话，避免两种传输同时占用 */
  function setEscTransport(t: 'link' | 'serial'): void {
    if (t === escTransport) return;
    if (escOpen) {
      if (escTransport === 'serial') requestEscSerialClose();
      else if (px4) requestPx4EscClose();
      else requestBlheliClose();
    }
    localError = '';
    escTransport = t;
    scanRows = [];
    escSnap = null;
    escValues = {};
    escFieldErr = {};
    escError = '';
    escInfo = '';
    escPropsOff = false;
    refresh();
  }

  function refreshSerialPorts(): void {
    if (!requestEscSerialList()) {
      localError = passthroughState.serialError || { key: 'full.full-big-a.pt.err.listSerialFailed' };
    }
    refresh();
  }

  // ---- PX4 电调直通：打开前前提检查 + PX4 侧诊断（serialpassthrough status / dmesg）----

  /** 打开 PX4 电调直通前的前置检查；返回空串表示可以打开，否则返回要显示的原因 */
  function px4OpenBlockReason(ch: number): Note {
    if (px4Armed) {
      return { key: 'full.full-big-a.pt.px4.errArmed' };
    }
    if (px4PassThruEn === 1) {
      return { key: 'full.full-big-a.pt.px4.errPassThruEn' };
    }
    const h = channelHint(ch);
    if (h.known && h.motor === null) {
      return {
        key: 'full.full-big-a.pt.px4.errUnassigned',
        params: { ch, output: h.output, outputIndex: ch + 1 }
      };
    }
    return '';
  }

  function sleepMs(ms: number): Promise<void> {
    return new Promise((resolve) => window.setTimeout(resolve, ms));
  }

  /** consoleState.text 在 requestConsoleExec 之后新增的部分（被 64 KB 上限裁剪过则退回整段缓冲） */
  function addedConsoleText(before: number): string {
    const t = consoleState.text;
    return t.length >= before ? t.slice(before) : t;
  }

  /**
   * 经 MAVLink shell 跑 PX4 侧诊断：
   *   - `serialpassthrough status`：确认 PX4 是否真的为当前 ESC 通道起了 bit-bang 直通实例。
   *     PX4 对 SERIAL_CONTROL 没有 ACK：PASSTHRU_EN 没设 / 固件不含 BITBANG / 通道未分配电机 / 已解锁时
   *     实例起不来，数据被静默丢弃，电调请求只会等到超时。
   *   - withLog=true 时再跑 `dmesg`，筛出与 serialpassthrough / bitbang 相关的日志行。
   */
  async function runPx4Diag(withLog: boolean): Promise<void> {
    if (px4DiagBusy) return;
    px4DiagBusy = true;
    refresh();
    try {
      px4LogLines = [];
      px4LogNote = '';
      const dev = 20 + (snap.px4EscOpen ? snap.px4EscChannel : Math.trunc(px4Channel));
      if (!consoleState.available) {
        px4DiagKind = 'unknown';
        px4Diag = { key: 'full.full-big-a.pt.px4Diag.noConsole' };
        return;
      }
      const before = consoleState.text.length;
      if (!requestConsoleExec('serialpassthrough status')) {
        px4DiagKind = 'unknown';
        px4Diag = consoleState.error || { key: 'full.full-big-a.pt.px4Diag.notSent' };
        return;
      }
      // 慢链路（BLE / 数传）上 shell 输出可能数百毫秒后才到：轮询到有结论或 3 s 超时
      let st = parseSerialPassthroughStatus(addedConsoleText(before), dev);
      const deadline = Date.now() + 3000;
      while (st.kind === 'unknown' && Date.now() < deadline) {
        await sleepMs(120);
        st = parseSerialPassthroughStatus(addedConsoleText(before), dev);
      }
      let missingFirmware = false;
      if (st.kind === 'instance') {
        px4DiagKind = 'ok';
        px4Diag = {
          key: 'full.full-big-a.pt.px4Diag.instance',
          params: { device: st.deviceId ?? '?', channel: st.channel ?? '?', baud: st.baud ?? 19200 }
        };
      } else if (st.kind === 'other') {
        px4DiagKind = 'warn';
        px4Diag = {
          key: 'full.full-big-a.pt.px4Diag.other',
          params: { device: st.deviceId ?? '?', channel: st.channel ?? '?', dev }
        };
      } else if (st.kind === 'missing') {
        missingFirmware = true;
        px4DiagKind = 'warn';
        px4Diag = { key: 'full.full-big-a.pt.px4Diag.missing' };
      } else if (st.kind === 'none') {
        px4DiagKind = 'warn';
        px4Diag = { key: 'full.full-big-a.pt.px4Diag.none' };
      } else {
        px4DiagKind = 'unknown';
        px4Diag = { key: 'full.full-big-a.pt.px4Diag.noOutput' };
      }
      if (withLog) {
        const logBefore = consoleState.text.length;
        if (!requestConsoleExec('dmesg')) {
          px4LogNote = consoleState.error || { key: 'full.full-big-a.pt.px4Diag.dmesgNotSent' };
        } else {
          await sleepMs(2600);
          const lines = filterPassthroughLog(addedConsoleText(logBefore));
          px4LogLines = lines;
          px4LogNote =
            lines.length > 0
              ? ''
              : missingFirmware
                ? { key: 'full.full-big-a.pt.px4Diag.dmesgMissing' }
                : { key: 'full.full-big-a.pt.px4Diag.dmesgNoLines' };
        }
      }
    } finally {
      px4DiagBusy = false;
      refresh();
    }
  }

  function toggleEscConnect(): void {
    localError = '';
    if (escTransport === 'serial') {
      if (snap.escSerialOpen) {
        requestEscSerialClose();
      } else {
        const port = escSerialPort.trim();
        if (port === '') {
          localError = { key: 'full.full-big-a.pt.err.choosePort' };
          return;
        }
        scanRows = [];
        if (!requestEscSerialOpen(port, Math.trunc(escSerialBaud), escSerialDtrReset)) {
          localError = passthroughState.escSerial.error || { key: 'full.full-big-a.pt.err.sendFailedUnavailable' };
        }
      }
    } else if (px4) {
      if (snap.px4EscOpen) {
        requestPx4EscClose();
      } else {
        const why = px4OpenBlockReason(Math.trunc(px4Channel));
        if (why !== '') {
          localError = why;
          refresh();
          return;
        }
        scanRows = [];
        px4Diag = '';
        px4DiagKind = '';
        px4LogLines = [];
        px4LogNote = '';
        if (!requestPx4EscOpen(px4Channel)) {
          localError = passthroughState.px4Esc.error || { key: 'full.full-big-a.pt.err.sendFailedUnavailable' };
        }
      }
    } else if (snap.blheliOpen) {
      requestBlheliClose();
    } else {
      scanRows = [];
      requestBlheliOpen();
    }
    refresh();
  }

  const localReplyTimeouts: Record<number, number> = {};
  let reqSeq = 0;
  function nextId(): number {
    reqSeq += 1;
    return reqSeq;
  }

  function waitReply(id: number, timeoutMs: number): Promise<BlheliReplyFrame> {
    // 关闭事件只看当前传输方式对应的状态帧，避免其它会话的开关误伤在途请求
    const stateType = escTransport === 'serial' ? 'blheli.serial.state' : px4 ? 'blheli.px4.state' : 'blheli.state';
    return new Promise((resolve) => {
      let done = false;
      let off: () => void = () => {};
      localReplyTimeouts[id] = timeoutMs;
      const timer = window.setTimeout(() => {
        finish({
          type: 'blheli.error',
          id,
          code: 'local_timeout',
          message: ''
        });
      }, timeoutMs + 1500);
      function finish(r: BlheliReplyFrame): void {
        if (done) return;
        done = true;
        window.clearTimeout(timer);
        off();
        resolve(r);
      }
      off = onPassthroughFrame((f: PassthroughFrame) => {
        if ((f.type === 'blheli.reply' || f.type === 'blheli.error') && Number(f.id) === id) {
          finish(f as unknown as BlheliReplyFrame);
        } else if (f.type === stateType && !f.open) {
          finish({ type: 'blheli.error', id, code: 'closed', message: '' });
        }
      });
    });
  }

  async function sendAndWait(
    cmd: number,
    address: number,
    payload: Uint8Array,
    timeoutMs: number
  ): Promise<BlheliReplyFrame> {
    const id = nextId();
    const pending = waitReply(id, timeoutMs);
    const hex = bytesToHex(payload);
    let ok: boolean;
    if (escTransport === 'serial') ok = requestEscSerialRequest(id, cmd, address, hex, timeoutMs);
    else if (px4) ok = requestPx4EscRequest(id, cmd, address, hex, timeoutMs);
    else ok = requestBlheliRequest(id, cmd, address, hex, timeoutMs);
    if (!ok) {
      return {
        type: 'blheli.error',
        id,
        code: 'send_failed',
        message: escErrText
      };
    }
    const reply = await pending;
    refresh();
    return reply;
  }

  function replyError(r: BlheliReplyFrame): Note {
    if (r.type !== 'blheli.error') return r.ackText || `ACK 0x${(r.ack ?? 0).toString(16)}`;
    if (r.code === 'local_timeout') {
      return {
        key: 'full.full-big-a.pt.wait.replyTimeout',
        params: { ms: localReplyTimeouts[r.id] ?? '?' }
      };
    }
    if (r.code === 'closed') return { key: 'full.full-big-a.pt.err.closed' };
    if (r.code === 'send_failed') return r.message || { key: 'full.full-big-a.pt.err.sendFailedUnavailable' };
    return r.message || r.code || { key: 'full.full-big-a.pt.err.timeout' };
  }

  async function queryInterface(): Promise<void> {
    if (querying || scanning || !escIsOpen()) return;
    localError = '';
    querying = true;
    try {
      for (const cmd of [0x31, 0x32, 0x33]) {
        const r = await sendAndWait(cmd, 0, new Uint8Array(), 2500);
        if (r.type === 'blheli.error') {
          localError = {
            key: 'full.full-big-a.pt.err.interfaceQuery',
            params: { cmd: cmd.toString(16), error: noteText(replyError(r)) }
          };
          break;
        }
      }
    } finally {
      querying = false;
      refresh();
    }
  }

  function formatDeviceId(hex: string | undefined): string {
    const bytes = hexToBytes(hex ?? '') ?? new Uint8Array();
    return Array.from(bytes)
      .map((b) => b.toString(16).padStart(2, '0').toUpperCase())
      .join(' ');
  }

  async function scanEscs(): Promise<void> {
    if (scanning || querying || !escIsOpen()) return;
    localError = '';
    scanning = true;
    // PX4 链路直通一次只绑定一个 ESC 通道，扫描只针对该通道
    const channels = px4Link
      ? [Math.max(0, Math.min(7, Math.trunc(snap.px4EscChannel)))]
      : Array.from({ length: Math.max(1, Math.min(8, Math.trunc(scanCount))) }, (_, i) => i);
    const rows: ScanRow[] = channels.map((ch) => ({
      ch,
      status: t('full.full-big-a.pt.scan.status.waiting'),
      id: '',
      error: ''
    }));
    scanRows = rows.map((r) => ({ ...r }));
    try {
      for (const row of rows) {
        if (!escIsOpen()) {
          row.status = t('full.full-big-a.pt.scan.status.aborted');
          row.error = { key: 'full.full-big-a.pt.err.closed' };
          scanRows = rows.map((r) => ({ ...r }));
          break;
        }
        row.status = t('full.full-big-a.pt.scan.status.reset');
        scanRows = rows.map((r) => ({ ...r }));
        const reset = await sendAndWait(0x35, 0, new Uint8Array([row.ch]), 2500);
        if (reset.type === 'blheli.error' || !reset.ok) {
          row.status = t('full.full-big-a.pt.scan.status.noResponse');
          row.error = replyError(reset);
          scanRows = rows.map((r) => ({ ...r }));
          continue;
        }
        row.status = t('full.full-big-a.pt.scan.status.readSign');
        scanRows = rows.map((r) => ({ ...r }));
        const init = await sendAndWait(0x37, 0, new Uint8Array([row.ch]), 6000);
        if (init.type === 'blheli.error') {
          row.status =
            init.ok === undefined
              ? t('full.full-big-a.pt.scan.status.timeoutNoReply')
              : t('full.full-big-a.pt.scan.status.unrecognized');
          row.error = replyError(init);
        } else if (!init.ok) {
          row.status = t('full.full-big-a.pt.scan.status.unrecognized');
          row.error = replyError(init);
        } else {
          const id = formatDeviceId(init.payloadHex);
          if (id === '') {
            row.status = t('full.full-big-a.pt.scan.status.answeredNoSign');
          } else {
            row.status = t('full.full-big-a.pt.scan.status.identified');
            row.id = id;
          }
        }
        scanRows = rows.map((r) => ({ ...r }));
      }
    } finally {
      scanning = false;
      refresh();
    }
  }

  function parseIntStrict(s: string, max: number): number | null {
    const t = s.trim();
    if (!/^(0x[0-9a-fA-F]+|[0-9a-fA-F]+)$/.test(t)) return null;
    // 输入一律按十六进制解释（与界面上的“cmd（hex）”标注一致），不带 0x 前缀也按 hex 解析。
    const v = parseInt(t.replace(/^0x/i, ''), 16);
    if (!Number.isInteger(v) || v < 0 || v > max) return null;
    return v;
  }

  async function sendRaw(): Promise<void> {
    if (rawBusy || scanning || querying || !escIsOpen()) return;
    localError = '';
    const cmd = parseIntStrict(rawCmd, 0xff);
    const address = parseIntStrict(rawAddress, 0xffff);
    const payload = hexToBytes(rawPayload);
    if (cmd === null) {
      localError = { key: 'full.full-big-a.pt.err.cmdInvalid' };
      return;
    }
    if (address === null) {
      localError = { key: 'full.full-big-a.pt.err.addrInvalid' };
      return;
    }
    if (payload === null) {
      localError = { key: 'full.full-big-a.pt.err.payloadInvalid' };
      return;
    }
    if (payload.length > 256) {
      localError = { key: 'full.full-big-a.pt.err.payloadTooLong' };
      return;
    }
    const timeout = Math.max(50, Math.min(10000, Math.trunc(rawTimeout)));
    rawBusy = true;
    try {
      const r = await sendAndWait(cmd, address, payload, timeout);
      if (r.type === 'blheli.error') {
        localError = { key: 'full.full-big-a.pt.err.requestFailed', params: { error: noteText(replyError(r)) } };
      }
    } finally {
      rawBusy = false;
      refresh();
    }
  }

  function selectTab(t: Tab): void {
    tab = t;
    if (t === 'dshot') {
      refresh();
      requestEscSerialGet();
      requestEscSerialList();
      if (passthroughState.available && px4) requestPx4EscGet();
    }
  }

  onMount(() => {
    const releaseParams = acquireParams();
    refresh();
    requestPassthroughGet();
    requestEscSerialGet();
    requestEscSerialList();
    const timer = window.setInterval(refresh, 250);
    return () => {
      window.clearInterval(timer);
      releaseParams();
    };
  });
</script>

<div class="pt">
  <div class="hdr">
    <b>{t('full.full-big-a.pt.hdr.title')}</b>
    <div class="tabs">
      <button class="tb" class:on={tab === 'serial'} onclick={() => selectTab('serial')}>
        {t('full.full-big-a.pt.tab.serial')}
      </button>
      <button class="tb" class:on={tab === 'dshot'} onclick={() => selectTab('dshot')}>
        {t('full.full-big-a.pt.tab.dshot')}{px4 ? t('full.full-big-a.pt.tab.px4Suffix') : ''}
      </button>
    </div>
    <span class="grow"></span>
    {#if !snap.available}<span class="dim">{t('full.full-big-a.pt.offline.note')}</span>{/if}
  </div>

  {#if !snap.available}
    <div class="warn">
      {t('full.full-big-a.pt.offline.warn')}
    </div>
  {/if}

  {#if tab === 'serial'}
    <div class="row">
      <span class="badge" class:ok={snap.serial.open}>
        {snap.serial.open ? t('full.full-big-a.pt.serial.open') : t('full.full-big-a.pt.serial.closed')}
      </span>
      <label>
        {t('full.full-big-a.pt.serial.target')}
        <select bind:value={dev} disabled={snap.serial.open || !snap.available}>
          {#each devices as d (d.value)}
            <option value={d.value}>{d.label}</option>
          {/each}
        </select>
      </label>
      <label>
        {t('full.full-big-a.pt.serial.baud')}
        <input
          class="num"
          type="number"
          min="0"
          bind:value={baud}
          disabled={snap.serial.open}
          title={t('full.full-big-a.pt.serial.baudTitle')}
        />
      </label>
      <label>
        {t('full.full-big-a.pt.serial.timeout')}
        <input
          class="num"
          type="number"
          min="0"
          max="65535"
          bind:value={ptTimeout}
          disabled={snap.serial.open}
          title={t('full.full-big-a.pt.serial.timeoutTitle')}
        />
      </label>
      <label class="chk">
        <input type="checkbox" bind:checked={exclusive} disabled={snap.serial.open} />
        {t('full.full-big-a.pt.serial.exclusive')}
      </label>
      <span class="grow"></span>
      {#if snap.serial.open}
        <button class="tb danger" onclick={closeSerial} disabled={!snap.available}>
          {t('full.full-big-a.pt.serial.close')}
        </button>
      {:else}
        <button class="tb primary" onclick={openSerial} disabled={!snap.available || snap.blheliOpen}>
          {t('full.full-big-a.pt.serial.openBtn')}
        </button>
      {/if}
    </div>
    <div class="note">
      {t('full.full-big-a.pt.serial.noteBefore')}<code>SERIAL_CONTROL</code>{t('full.full-big-a.pt.serial.noteAfter')}
    </div>
    {#if snap.serial.open}
      <div class="note">
        {t('full.full-big-a.pt.serial.current', {
          device: snap.serial.device,
          baud: snap.serial.baud === 0 ? t('full.full-big-a.pt.serial.keep') : snap.serial.baud,
          timeout: snap.serial.timeoutMs,
          mode: snap.serial.exclusive
            ? t('full.full-big-a.pt.serial.exclusiveMode')
            : t('full.full-big-a.pt.serial.nonExclusive'),
          tx: snap.serial.txBytes,
          rx: snap.serial.rxBytes,
          frames: snap.serial.rxFrames
        })}
      </div>
    {/if}
    {#if snap.serialError || localError}<div class="warn">{noteText(localError) || snap.serialError}</div>{/if}
    {#if snap.serialNotice}<div class="dim">
        {snap.serialNotice}{snap.lastTx ? t('full.full-big-a.pt.serial.recentTx', { hex: snap.lastTx }) : ''}
      </div>{/if}
    <div class="row">
      <span class="dim">{t('full.full-big-a.pt.serial.rxLabel', { len: snap.rxLen })}</span>
      <span class="grow"></span>
      <button class="tb" class:on={displayMode === 'text'} onclick={() => switchDisplay('text')}>
        {t('full.full-big-a.pt.serial.text')}
      </button>
      <button class="tb" class:on={displayMode === 'hex'} onclick={() => switchDisplay('hex')}>HEX</button>
      <button class="tb" onclick={clearSerial} disabled={!snap.available}>
        {t('full.full-big-a.pt.serial.clearRx')}
      </button>
    </div>
    <pre class="out">{snap.rxText || t('full.full-big-a.pt.serial.emptyRx')}</pre>
    <div class="row">
      <select
        bind:value={sendEncoding}
        disabled={!snap.serial.open}
        title={t('full.full-big-a.pt.serial.sendEncoding')}
      >
        <option value="text">{t('full.full-big-a.pt.serial.textUtf8')}</option>
        <option value="hex">{t('full.full-big-a.pt.serial.hexBytes')}</option>
      </select>
      {#if sendEncoding === 'text'}
        <select
          bind:value={lineEnding}
          disabled={!snap.serial.open}
          title={t('full.full-big-a.pt.serial.lineEndingTitle')}
        >
          <option value="\r\n">CRLF (\r\n)</option>
          <option value="\n">LF (\n)</option>
          <option value="\r">CR (\r)</option>
          <option value="">{t('full.full-big-a.pt.serial.noNewline')}</option>
        </select>
      {/if}
      <input
        class="grow mono"
        bind:value={sendInput}
        placeholder={sendEncoding === 'hex'
          ? t('full.full-big-a.pt.serial.placeholderHex')
          : t('full.full-big-a.pt.serial.placeholderText')}
        disabled={!snap.serial.open}
        onkeydown={(e) => {
          if (e.key === 'Enter') sendSerial();
        }}
      />
      <button class="tb primary" onclick={sendSerial} disabled={!snap.serial.open}>
        {t('full.full-big-a.pt.serial.send')}
      </button>
    </div>
  {:else}
    <!-- 连接方式：飞控链路直通（ArduPilot 4way / PX4 SERIAL_CONTROL ESC）或本机独立串口 -->
    <div class="row">
      <span class="dim">{t('full.full-big-a.pt.transport.label')}</span>
      <button
        class="tb"
        class:on={escTransport === 'link'}
        disabled={escOpen || scanning || querying || rawBusy || escBusy}
        onclick={() => setEscTransport('link')}
      >
        {px4 ? t('full.full-big-a.pt.transport.linkPx4') : t('full.full-big-a.pt.transport.linkAp')}
      </button>
      <button
        class="tb"
        class:on={escTransport === 'serial'}
        disabled={escOpen || scanning || querying || rawBusy || escBusy}
        onclick={() => setEscTransport('serial')}
      >
        {t('full.full-big-a.pt.transport.serial')}
      </button>
      <span class="grow"></span>
      <span class="badge" class:ok={escOpen}>
        {escOpen
          ? escTransport === 'serial'
            ? t('full.full-big-a.pt.badge.serialOpen', {
                port: snap.escSerialPort || t('full.full-big-a.pt.serial.portFallback')
              })
            : px4
              ? snap.px4EscSettling
                ? t('full.full-big-a.pt.badge.px4Starting', {
                    channel: px4EscChannelShort(snap.px4EscChannel, channelHint(snap.px4EscChannel))
                  })
                : t('full.full-big-a.pt.badge.px4Open', {
                    channel: px4EscChannelShort(snap.px4EscChannel, channelHint(snap.px4EscChannel))
                  })
              : t('full.full-big-a.pt.badge.dshotBusy')
          : t('full.full-big-a.pt.badge.notConnected')}
      </span>
      {#if escOpen}
        <span class="dim">
          {t('full.full-big-a.pt.pending.label', {
            pending: escPending
              ? `id ${escPending.id} · cmd 0x${escPending.cmd.toString(16).padStart(2, '0')}`
              : t('full.full-big-a.pt.pending.idle')
          })}
        </span>
      {/if}
    </div>

    {#if escTransport === 'link'}
      {#if px4}
        <div class="row">
          <label>
            {t('full.full-big-a.pt.px4.escChannel')}
            <select bind:value={px4Channel} disabled={escOpen || scanning || querying || rawBusy || escBusy}>
              {#each Array.from({ length: 8 }, (_, i) => i) as i (i)}
                <option value={i}>{px4EscChannelOption(i, channelHint(i))}</option>
              {/each}
            </select>
          </label>
          <span class="dim">{t('full.full-big-a.pt.px4.channelNote')}</span>
          <span class="grow"></span>
          <button
            class="tb primary"
            onclick={toggleEscConnect}
            disabled={(!snap.available && !escOpen) || scanning || querying || rawBusy || escBusy}
          >
            {escOpen ? t('full.full-big-a.pt.px4.close') : t('full.full-big-a.pt.px4.open')}
          </button>
        </div>
        <div class="row">
          <span class="dim">
            {t('full.full-big-a.pt.px4.prereq', {
              armed: px4Armed ? t('full.full-big-a.pt.px4.armed') : t('full.full-big-a.pt.px4.disarmed'),
              passthru: px4PassThruEn === null ? t('full.full-big-a.pt.px4.unknown') : px4PassThruEn,
              mapping:
                channelHint(px4Channel).motor !== null
                  ? t('full.full-big-a.pt.px4.mappingMotor', { motor: channelHint(px4Channel).motor ?? '—' })
                  : channelHint(px4Channel).known
                    ? t('full.full-big-a.pt.px4.unassignedMotor')
                    : t('full.full-big-a.pt.px4.unknown')
            })}
          </span>
          <span class="grow"></span>
          {#if escOpen}
            <button class="tb" onclick={() => runPx4Diag(false)} disabled={px4DiagBusy || !consoleOk}>
              {px4DiagBusy ? t('full.full-big-a.pt.px4.checking') : t('full.full-big-a.pt.px4.check')}
            </button>
            <button class="tb" onclick={() => runPx4Diag(true)} disabled={px4DiagBusy || !consoleOk}>
              {t('full.full-big-a.pt.px4.viewLog')}
            </button>
          {/if}
        </div>
        {#if escOpen && snap.px4EscSettling}
          <div class="dim">{t('full.full-big-a.pt.px4.settling')}</div>
        {/if}
        {#if px4Diag !== ''}
          <div class={px4DiagKind === 'ok' ? 'okText' : 'warn'}>{noteText(px4Diag)}</div>
        {/if}
        {#if px4LogNote !== ''}<div class="warn">{noteText(px4LogNote)}</div>{/if}
        {#if px4LogLines.length > 0}
          <pre class="out">{px4LogLines.join('\n')}</pre>
        {/if}
        <div class="dim">
          {t('full.full-big-a.pt.px4.channelHintBefore')}<b>{t('full.full-big-a.pt.px4.channelHintNotMotor')}</b>{t(
            'full.full-big-a.pt.px4.channelHintMid'
          )}<code>output N is not assigned to a motor</code>{t('full.full-big-a.pt.px4.channelHintAfter')}
        </div>
        <div class="note">
          {t('full.full-big-a.pt.px4.note.a')}<code>SERIAL_CONTROL</code>{t('full.full-big-a.pt.px4.note.b')}<b>
            19200 baud
          </b>{t('full.full-big-a.pt.px4.note.c')}<code>SERIAL_CONTROL(REPLY)</code>{t(
            'full.full-big-a.pt.px4.note.d'
          )}<code>CONFIG_DRIVERS_SERIALPASSTHROUGH</code>{t('full.full-big-a.pt.px4.note.e')}<code>
            CONFIG_SERIALPASSTHROUGH_BITBANG
          </code>{t('full.full-big-a.pt.px4.note.f')}<code>PASSTHRU_EN=1</code>{t('full.full-big-a.pt.px4.note.g')}<b>
            {t('full.full-big-a.pt.px4.note.h')}
          </b>{t('full.full-big-a.pt.px4.note.i')}<b>{t('full.full-big-a.pt.px4.note.j')}</b>{t(
            'full.full-big-a.pt.px4.note.k'
          )}<code>serialpassthrough status</code>{t('full.full-big-a.pt.px4.note.l')}<b>
            {t('full.full-big-a.pt.px4.note.m')}
          </b>
        </div>
      {:else}
        <div class="row">
          <span class="dim">
            {t('full.full-big-a.pt.ap.alternativeBefore')}<code>AP_BLHeli</code>{t(
              'full.full-big-a.pt.ap.alternativeAfter'
            )}
          </span>
          <span class="grow"></span>
          <button
            class="tb primary"
            onclick={toggleEscConnect}
            disabled={(!snap.available && !escOpen) ||
              scanning ||
              querying ||
              rawBusy ||
              escBusy ||
              (!escOpen && snap.serial.open)}
          >
            {escOpen ? t('full.full-big-a.pt.ap.disconnect') : t('full.full-big-a.pt.ap.connect')}
          </button>
        </div>
        <div class="note">
          {t('full.full-big-a.pt.ap.note1')}<b>{t('full.full-big-a.pt.ap.note2')}</b>{t(
            'full.full-big-a.pt.ap.note3'
          )}<code>AP_BLHeli</code>{t('full.full-big-a.pt.ap.note4')}<code>SERVO_BLH_AUTO=1</code>{t(
            'full.full-big-a.pt.ap.note5'
          )}<code>SERVO_BLH_MASK</code>{t('full.full-big-a.pt.ap.note6')}<code>SERVO_BLH_PORT</code>{t(
            'full.full-big-a.pt.ap.note7'
          )}<b>{t('full.full-big-a.pt.ap.note8')}</b>{t('full.full-big-a.pt.ap.note9')}<b>
            {t('full.full-big-a.pt.ap.note10')}
          </b>{t('full.full-big-a.pt.ap.note11')}
        </div>
      {/if}
    {:else}
      <div class="row">
        <label>
          {t('full.full-big-a.pt.serialEsc.portLabel')}
          <select bind:value={escSerialPort} disabled={escOpen}>
            {#if snap.escSerialPorts.length === 0}
              <option value={escSerialPort}>{escSerialPort || t('full.full-big-a.pt.serialEsc.noPorts')}</option>
            {/if}
            {#if escSerialPort && !snap.escSerialPorts.some((p) => p.name === escSerialPort)}
              <option value={escSerialPort}>{t('full.full-big-a.pt.serialEsc.manual', { port: escSerialPort })}</option>
            {/if}
            {#each snap.escSerialPorts as p (p.name)}
              <option value={p.name}>
                {p.name}{p.desc ? ' — ' + p.desc : ''}{p.kind === 'bluetooth'
                  ? t('full.full-big-a.pt.serialEsc.bluetooth')
                  : ''}
              </option>
            {/each}
          </select>
        </label>
        <button class="tb" onclick={refreshSerialPorts} disabled={escOpen}>
          {t('full.full-big-a.pt.serialEsc.refresh')}
        </button>
        <label>
          {t('full.full-big-a.pt.serial.baud')}
          <input
            class="num"
            type="number"
            min="1200"
            max="12000000"
            bind:value={escSerialBaud}
            disabled={escOpen}
            title={t('full.full-big-a.pt.serialEsc.baudTitle')}
          />
        </label>
        <label class="chk" title={t('full.full-big-a.pt.serialEsc.dtrTitle')}>
          <input type="checkbox" bind:checked={escSerialDtrReset} disabled={escOpen} />
          {t('full.full-big-a.pt.serialEsc.dtrReset')}
        </label>
        <span class="grow"></span>
        <button
          class="tb primary"
          onclick={toggleEscConnect}
          disabled={scanning || querying || rawBusy || escBusy || (!escOpen && escSerialPort.trim() === '')}
        >
          {escOpen ? t('full.full-big-a.pt.serialEsc.close') : t('full.full-big-a.pt.serialEsc.open')}
        </button>
      </div>
      <div class="note">
        {t('full.full-big-a.pt.serialEsc.note1')}<b>{t('full.full-big-a.pt.serialEsc.note2')}</b>{t(
          'full.full-big-a.pt.serialEsc.note3'
        )}<code>SERVO_BLH_PORT</code>{t('full.full-big-a.pt.serialEsc.note4')}<code>esc_4way start -d</code>{t(
          'full.full-big-a.pt.serialEsc.note5'
        )}<code>115200</code>{t('full.full-big-a.pt.serialEsc.note6')}
      </div>
    {/if}

    {#if escErrText || localError}<div class="warn">{noteText(localError) || escErrText}</div>{/if}

    {#if escOpen}
      <div class="sec">
        <div class="secH">{t('full.full-big-a.pt.esc.secTitle')}</div>
        <div class="row">
          <label>
            {t('full.full-big-a.pt.esc.channel')}
            <select
              value={activeChannel}
              disabled={px4Link || escBusy || scanning || querying || rawBusy}
              onchange={(e) => (escChannel = Number((e.currentTarget as HTMLSelectElement).value))}
            >
              {#each Array.from({ length: 8 }, (_, i) => i) as i (i)}
                <option value={i}>{t('full.full-big-a.pt.esc.channelOption', { ch: i, esc: i + 1 })}</option>
              {/each}
            </select>
          </label>
          <button class="tb primary" onclick={readEscConfig} disabled={escBusyOther()}>
            {escBusy ? t('full.full-big-a.pt.esc.processing') : t('full.full-big-a.pt.esc.read')}
          </button>
          <label class="chk" title={t('full.full-big-a.pt.esc.propsOffTitle')}>
            <input type="checkbox" bind:checked={escPropsOff} disabled={escBusy} />
            {t('full.full-big-a.pt.esc.propsRemoved')}
          </label>
          <button
            class="tb primary"
            onclick={saveEscConfig}
            disabled={escSnap === null || !escSnap.writable || escDirty === 0 || !escPropsOff || escBusyOther()}
          >
            {t('full.full-big-a.pt.esc.save')}{escDirty > 0
              ? t('full.full-big-a.pt.esc.saveCount', { n: escDirty })
              : ''}
          </button>
          <button class="tb" onclick={resetEscEdits} disabled={escSnap === null || escDirty === 0 || escBusy}>
            {t('full.full-big-a.pt.esc.reset')}
          </button>
        </div>
        {#if px4Link}
          <div class="dim">
            {t('full.full-big-a.pt.esc.px4Bound', {
              channel: px4EscChannelShort(snap.px4EscChannel, channelHint(snap.px4EscChannel)),
              device: 20 + snap.px4EscChannel
            })}
          </div>
        {/if}
        <div class="note">
          {t('full.full-big-a.pt.esc.note1')}<b>BLHeli_S</b>{t('full.full-big-a.pt.esc.note2')}<b>AM32</b>{t(
            'full.full-big-a.pt.esc.note3'
          )}
        </div>
        {#if escInfo}<div class="okText">{noteText(escInfo)}</div>{/if}
        {#if escSnap !== null}
          <div class="escinfo">
            <span class="badge ok">{escSnap.family === 'am32' ? 'AM32' : 'BLHeli_S'}</span>
            <span class="dim">
              {t('full.full-big-a.pt.esc.channelInfo', { ch: escSnap.channel })} · {escSnap.firmware} · {escSnap
                .hardware.mcuName} ·
              {t('full.full-big-a.pt.esc.signature')}
              {hex4(escSnap.init.signature)} · {t('full.full-big-a.pt.esc.paramArea')}
              {hex4(escSnap.hardware.address)} · {t('full.full-big-a.pt.esc.layout')}
              {escSnap.layoutRevision}
            </span>
            {#if escSnap.name}<span class="dim">{t('full.full-big-a.pt.esc.name', { name: escSnap.name })}</span>{/if}
            {#if !escSnap.writable}<span class="badText">{t('full.full-big-a.pt.esc.readOnly')}</span>{/if}
          </div>
          {#if escSnap.warning}<div class="warn">{escSnap.warning}</div>{/if}
          {#if escSnap.writable}
            {#each escGroups as g (g.name)}
              <div class="escgrp">
                <div class="escgrph">{g.name}</div>
                {#each g.fields as f (f.key)}
                  <div class="escrow">
                    <span class="esclab" title={f.hint || f.key}>
                      {f.label}
                      {#if escFieldChanged(escSnap, f, escValues)}<em class="chg">
                          {t('full.full-big-a.pt.esc.changed')}
                        </em>{/if}
                    </span>
                    {#if f.type === 'number'}
                      <input
                        class="num escnum"
                        type="number"
                        min={f.min}
                        max={f.max}
                        step={f.step ?? 1}
                        value={fieldDisplayValue(f, escValues[f.key] ?? 0)}
                        disabled={escBusy}
                        onchange={(e) => onEscNumber(f, e)}
                      />
                      {#if f.unit}<span class="unit">{f.unit}</span>{/if}
                    {:else if f.type === 'bool'}
                      <select
                        class="escsel"
                        value={escValues[f.key] ?? 0}
                        disabled={escBusy}
                        onchange={(e) => onEscSelect(f, e)}
                      >
                        <option value={0}>{t('full.full-big-a.pt.esc.off')}</option>
                        <option value={1}>{t('full.full-big-a.pt.esc.on')}</option>
                      </select>
                    {:else}
                      <select
                        class="escsel"
                        value={escValues[f.key] ?? 0}
                        disabled={escBusy}
                        onchange={(e) => onEscSelect(f, e)}
                      >
                        {#each f.options ?? [] as o (o.value)}
                          <option value={o.value}>{o.label}</option>
                        {/each}
                      </select>
                    {/if}
                    <span class={escFieldErr[f.key] ? 'esctip err' : 'esctip'}>
                      {noteText(escFieldErr[f.key]) || f.hint || ''}
                    </span>
                  </div>
                {/each}
              </div>
            {/each}
          {:else}
            <div class="dim">{t('full.full-big-a.pt.esc.unsupportedFirmwareNote')}</div>
          {/if}
        {:else if !escBusy}
          <div class="dim">
            {t('full.full-big-a.pt.esc.emptyHint1')}<b>AM32</b>{t('full.full-big-a.pt.esc.emptyHint2')}<b>
              BLHeli_S
            </b>{t('full.full-big-a.pt.esc.emptyHint3')}
          </div>
        {/if}
        {#if escError}<div class="warn">{noteText(escError)}</div>{/if}
      </div>
      <div class="sec">
        <div class="secH">{t('full.full-big-a.pt.iface.title')}</div>
        <div class="row">
          <button
            class="tb"
            onclick={queryInterface}
            disabled={querying ||
              scanning ||
              rawBusy ||
              escBusy ||
              escPending !== null ||
              (px4Link && snap.px4EscSettling)}
          >
            {querying ? t('full.full-big-a.pt.iface.querying') : t('full.full-big-a.pt.iface.query')}
          </button>
          <span class="dim">
            {t('full.full-big-a.pt.iface.protocol', { version: snap.info.protocolVersion ?? '—' })} · {t(
              'full.full-big-a.pt.iface.interface',
              {
                name: snap.info.interfaceName || '—'
              }
            )} · {t('full.full-big-a.pt.iface.firmware', { fw: snap.info.firmware || '—' })}
          </span>
        </div>
      </div>
      <div class="sec">
        <div class="secH">{t('full.full-big-a.pt.scan.title')}</div>
        <div class="row">
          <label>
            {t('full.full-big-a.pt.scan.count')}<input
              class="num"
              type="number"
              min="1"
              max="8"
              bind:value={scanCount}
              disabled={px4Link || scanning || querying || rawBusy || escBusy}
            />
          </label>
          <button
            class="tb primary"
            onclick={scanEscs}
            disabled={scanning ||
              querying ||
              rawBusy ||
              escBusy ||
              escPending !== null ||
              (px4Link && snap.px4EscSettling)}
          >
            {scanning ? t('full.full-big-a.pt.scan.scanning') : t('full.full-big-a.pt.scan.btn')}
          </button>
          <span class="dim">
            {px4Link
              ? t('full.full-big-a.pt.scan.px4Hint', { channel: snap.px4EscChannel })
              : t('full.full-big-a.pt.scan.hint')}
          </span>
        </div>
        {#if scanRows.length > 0}
          <table>
            <thead>
              <tr>
                <th>{t('full.full-big-a.pt.scan.thChannel')}</th><th>{t('full.full-big-a.pt.scan.thStatus')}</th><th>
                  {t('full.full-big-a.pt.scan.thDevice')}
                </th><th>{t('full.full-big-a.pt.scan.thError')}</th>
              </tr>
            </thead>
            <tbody>
              {#each scanRows as r (r.ch)}
                <tr>
                  <td>{r.ch}</td>
                  <td>{noteText(r.status)}</td>
                  <td class="mono">{r.id || '—'}</td>
                  <td class="err">{noteText(r.error) || '—'}</td>
                </tr>
              {/each}
            </tbody>
          </table>
        {/if}
      </div>
      <div class="sec">
        <div class="secH">{t('full.full-big-a.pt.raw.title')}</div>
        <div class="row">
          <label>
            {t('full.full-big-a.pt.raw.cmd')}<input
              class="num mono"
              bind:value={rawCmd}
              disabled={rawBusy || scanning || querying || escBusy}
            />
          </label>
          <label>
            {t('full.full-big-a.pt.raw.address')}<input
              class="num mono"
              bind:value={rawAddress}
              disabled={rawBusy || scanning || querying || escBusy}
            />
          </label>
          <label class="grow">
            {t('full.full-big-a.pt.raw.payload')}<input
              class="mono"
              bind:value={rawPayload}
              placeholder={t('full.full-big-a.pt.raw.payloadPlaceholder')}
              disabled={rawBusy || scanning || querying || escBusy}
            />
          </label>
          <label>
            {t('full.full-big-a.pt.serial.timeout')}<input
              class="num"
              type="number"
              min="50"
              max="10000"
              bind:value={rawTimeout}
              disabled={rawBusy || scanning || querying || escBusy}
            />
          </label>
          <button
            class="tb"
            onclick={sendRaw}
            disabled={rawBusy ||
              scanning ||
              querying ||
              escBusy ||
              escPending !== null ||
              (px4Link && snap.px4EscSettling)}
          >
            {rawBusy ? t('full.full-big-a.pt.raw.waiting') : t('full.full-big-a.pt.serial.send')}
          </button>
        </div>
        {#if snap.lastReply}
          <div class="reply">
            <span>
              cmd 0x{snap.lastReply.cmd?.toString(16).padStart(2, '0')} · {t('full.full-big-a.pt.raw.addressLabel')} 0x{(
                snap.lastReply.address ?? 0
              )
                .toString(16)
                .padStart(4, '0')} · {t('full.full-big-a.pt.raw.sourceLabel')}
              {replySourceLabel(snap.lastReply.source)} ·
            </span>
            {#if snap.lastReply.type === 'blheli.reply'}
              <span class:okText={snap.lastReply.ok} class:badText={!snap.lastReply.ok}>
                ACK 0x{(snap.lastReply.ack ?? 0).toString(16).padStart(2, '0')}
                {snap.lastReply.ackText}
              </span>
              <div class="mono payload">
                payload: {snap.lastReply.payloadHex || t('full.full-big-a.pt.raw.emptyPayload')}
              </div>
            {:else}
              <span class="badText">{snap.lastReply.code}: {snap.lastReply.message}</span>
            {/if}
          </div>
        {/if}
      </div>
    {:else}
      <div class="note">
        {#if escTransport === 'serial'}
          {t('full.full-big-a.pt.idle.serial')}
        {:else if px4}
          {t('full.full-big-a.pt.idle.px4')}
        {:else}
          {t('full.full-big-a.pt.idle.link')}
        {/if}
      </div>
    {/if}

    {#if px4}
      <div class="sec">
        <div class="secH">{t('full.full-big-a.pt.dshot.secTitle', { motor: escMotorNo })}</div>
        <div class="row">
          <span class="badge" class:ok={shellAvailable}>{t('full.full-big-a.pt.dshot.badge')}</span>
          <label>
            {t('full.full-big-a.pt.dshot.motor')}<input
              class="num"
              type="number"
              min="1"
              max="8"
              bind:value={escMotor}
            />
          </label>
          <label class="chk">
            <input type="checkbox" bind:checked={propsRemoved} />
            {t('full.full-big-a.pt.esc.propsRemoved')}
          </label>
          <span class="grow"></span>
        </div>
        <div class="note">
          {t('full.full-big-a.pt.dshot.note1')}<code>MAV_CMD_CONFIGURE_ACTUATOR</code>{t(
            'full.full-big-a.pt.dshot.note2'
          )}<strong>{t('full.full-big-a.pt.dshot.note3')}</strong>{t('full.full-big-a.pt.dshot.note4')}
        </div>
        <div class="row">
          <button
            class="tb primary"
            disabled={!snap.available || cmdBusy || !propsRemoved}
            onclick={() => sendPx4Esc(1, t('full.full-big-a.pt.dshot.labelBeep'))}
          >
            {t('full.full-big-a.pt.dshot.beep')}
          </button>
          <button
            class="tb"
            disabled={!snap.available || cmdBusy || !propsRemoved}
            onclick={() => sendPx4Esc(4, t('full.full-big-a.pt.dshot.labelDir1'))}
          >
            {t('full.full-big-a.pt.dshot.fwd')}
          </button>
          <button
            class="tb"
            disabled={!snap.available || cmdBusy || !propsRemoved}
            onclick={() => sendPx4Esc(5, t('full.full-big-a.pt.dshot.labelDir2'))}
          >
            {t('full.full-big-a.pt.dshot.rev')}
          </button>
          <button
            class="tb"
            disabled={!snap.available || cmdBusy || !propsRemoved}
            onclick={() => sendPx4Esc(2, t('full.full-big-a.pt.dshot.label3dOn'))}
          >
            {t('full.full-big-a.pt.dshot.3dOn')}
          </button>
          <button
            class="tb"
            disabled={!snap.available || cmdBusy || !propsRemoved}
            onclick={() => sendPx4Esc(3, t('full.full-big-a.pt.dshot.label3dOff'))}
          >
            {t('full.full-big-a.pt.dshot.3dOff')}
          </button>
        </div>
        {#if cmdBusy || (cmdLast !== null && cmdLast.done)}
          <div class={!cmdBusy && cmdLast !== null && cmdLast.error !== '' ? 'badText' : 'okText'}>
            {cmdResultText()}
          </div>
        {/if}
        <div class="dim">
          {t('full.full-big-a.pt.dshot.legacy1')}<code>dshot beep1 / normal / reverse -m {escMotorNo}</code> +
          <code>dshot save -m {escMotorNo}</code>{t('full.full-big-a.pt.dshot.legacy2')}<code>dshot</code>{t(
            'full.full-big-a.pt.dshot.legacy3'
          )}
        </div>
        <div class="dim">
          {t('full.full-big-a.pt.dshot.escInfo1')}<code>SERIAL_CONTROL</code>{t(
            'full.full-big-a.pt.dshot.escInfo2'
          )}<code>dshot esc_info -m {escMotorNo}</code>{t('full.full-big-a.pt.dshot.escInfo3')}<code>
            DSHOT_TEL_CFG
          </code>{t('full.full-big-a.pt.dshot.escInfo4')}
        </div>
      </div>
      <div class="sec">
        <div class="secH">{t('full.full-big-a.pt.shell.title')}</div>
        <div class="row">
          <input
            class="grow mono"
            bind:value={shellInput}
            placeholder={t('full.full-big-a.pt.shell.placeholder')}
            disabled={!shellAvailable}
            onkeydown={(e) => {
              if (e.key === 'Enter') runShell();
            }}
          />
          <button class="tb primary" disabled={!shellAvailable} onclick={() => runShell()}>
            {t('full.full-big-a.pt.serial.send')}
          </button>
          <button class="tb" disabled={!shellAvailable} onclick={clearShell}>
            {t('full.full-big-a.pt.shell.clear')}
          </button>
        </div>
        <div class="row">
          <button class="tb" disabled={!shellAvailable} onclick={() => runShell('dshot status')}>dshot status</button>
          <button class="tb" disabled={!shellAvailable} onclick={() => runShell('param show DSHOT*')}>
            param show DSHOT*
          </button>
          <button class="tb" disabled={!shellAvailable} onclick={() => runShell('param show PASSTHRU*')}>
            param show PASSTHRU*
          </button>
        </div>
        {#if dshotModernFw}
          <div class="warn">
            {t('full.full-big-a.pt.shell.newFw1')}<code>dshot</code>{t('full.full-big-a.pt.shell.newFw2')}<code>
              start
            </code>
            / <code>telemetry</code> / <code>stop</code> /
            <code>status</code>{t('full.full-big-a.pt.shell.newFw3')}<code>esc_info</code> / <code>beep1</code> /
            <code>reverse</code>
            /
            <code>normal</code> / <code>save</code>{t('full.full-big-a.pt.shell.newFw4')}<code>
              unrecognized flag
            </code>{t('full.full-big-a.pt.shell.newFw6')}
          </div>
        {/if}
        <div class="row">
          <span class="dim">{t('full.full-big-a.pt.shell.legacyLabel')}</span>
          <button
            class="tb"
            disabled={!shellAvailable || !dshotEscInfoAvailable}
            title={escInfoTitle}
            onclick={() => shellEsc('dshot esc_info')}
          >
            esc_info
          </button>
          <button
            class="tb"
            disabled={!shellAvailable || !propsRemoved || !dshotLegacyAvailable}
            title={legacyShellTitle('beep1', 'v1.18')}
            onclick={() => shellEsc('dshot beep1')}
          >
            beep1
          </button>
          <button
            class="tb"
            disabled={!shellAvailable || !propsRemoved || !dshotLegacyAvailable}
            title={legacyShellTitle('reverse', 'v1.18')}
            onclick={() => shellEsc('dshot reverse')}
          >
            reverse
          </button>
          <button
            class="tb"
            disabled={!shellAvailable || !propsRemoved || !dshotLegacyAvailable}
            title={legacyShellTitle('save', 'v1.18')}
            onclick={() => shellEsc('dshot save')}
          >
            save
          </button>
          <button
            class="tb"
            disabled={!shellAvailable || !propsRemoved || !dshotLegacyAvailable}
            title={legacyShellTitle('normal', 'v1.18')}
            onclick={() => shellEsc('dshot normal')}
          >
            normal
          </button>
        </div>
        {#if !propsRemoved && dshotLegacyAvailable}
          <div class="dim">
            {t('full.full-big-a.pt.shell.legacyHint')}
          </div>
        {/if}
        <pre class="out">{shellText ? shellText.slice(-8000) : t('full.full-big-a.pt.shell.empty')}</pre>
        <div class="dim">
          {t('full.full-big-a.pt.shell.fwHelp1')}<code>dshot status</code> / <code>dshot start</code> /
          <code>dshot stop</code>
          /
          <code>dshot telemetry -d &lt;{t('full.full-big-a.pt.shell.portWord')}&gt;</code>{t(
            'full.full-big-a.pt.shell.fwHelp2'
          )}<code>DSHOT_TEL_CFG</code>{t('full.full-big-a.pt.shell.fwHelp3')}<code>dshot reverse -m 1</code> +
          <code>dshot save -m 1</code>{t('full.full-big-a.pt.shell.fwHelp4')}<code>dshot normal -m 1</code> +
          <code>dshot save -m 1</code>{t('full.full-big-a.pt.shell.fwHelp5')}
        </div>
      </div>
    {/if}
  {/if}
</div>

<style>
  .pt {
    height: 100%;
    overflow: auto;
    padding: 8px;
    font-size: 12px;
    display: flex;
    flex-direction: column;
    gap: 6px;
    color: #cfe3f5;
  }
  .hdr {
    display: flex;
    align-items: center;
    gap: 8px;
    flex-wrap: wrap;
  }
  .tabs {
    display: flex;
    gap: 3px;
  }
  .grow {
    flex: 1;
    min-width: 0;
  }
  .dim {
    color: #5d7486;
    font-size: 11px;
  }
  .row {
    display: flex;
    align-items: center;
    gap: 6px;
    flex-wrap: wrap;
  }
  label {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    font-size: 11px;
    color: #8fa9bf;
  }
  label.chk {
    gap: 3px;
  }
  input,
  select {
    padding: 3px 6px;
    background: #0a1218;
    color: #cfe3f5;
    border: 1px solid #24303d;
    border-radius: 3px;
    font-size: 12px;
  }
  input.num {
    width: 5.5rem;
  }
  input.mono {
    font-family: ui-monospace, monospace;
    font-size: 11px;
  }
  input:disabled,
  select:disabled {
    opacity: 0.55;
  }
  .tb {
    padding: 3px 8px;
    background: #16222e;
    color: #cfe3f5;
    border: 1px solid #24303d;
    border-radius: 3px;
    font-size: 11px;
    cursor: pointer;
    white-space: nowrap;
  }
  .tb.on {
    background: #1d3a52;
    border-color: #2f5f86;
  }
  .tb.primary {
    background: #173a2a;
    border-color: #24503a;
    color: #b8f0cf;
  }
  .tb.danger {
    background: #3a1a1a;
    border-color: #5a2626;
    color: #ffb0b0;
  }
  .tb:disabled {
    opacity: 0.45;
    cursor: default;
  }
  .badge {
    padding: 1px 7px;
    border-radius: 8px;
    font-size: 11px;
    background: #2a2a22;
    color: #e0d49a;
    border: 1px solid #4a4326;
  }
  .badge.ok {
    background: #17351f;
    color: #9be8b4;
    border-color: #24533a;
  }
  .warn {
    font-size: 11px;
    color: #ff8f8f;
    background: #2a1414;
    border: 1px solid #4a1d1d;
    border-radius: 3px;
    padding: 4px 7px;
  }
  .note {
    font-size: 11px;
    color: #6e889e;
    line-height: 1.6;
  }
  .note code {
    color: #9fc3e0;
  }
  .out {
    min-height: 8rem;
    max-height: 40vh;
    margin: 0;
    padding: 6px 8px;
    overflow: auto;
    background: #0b131a;
    border: 1px solid #16222d;
    border-radius: 4px;
    color: #cfe3f5;
    font-family: ui-monospace, monospace;
    font-size: 11px;
    line-height: 1.5;
    white-space: pre-wrap;
  }
  .escinfo {
    display: flex;
    align-items: center;
    gap: 6px;
    flex-wrap: wrap;
  }
  .escgrp {
    border: 1px solid #16222d;
    border-radius: 4px;
    padding: 4px 6px;
    display: flex;
    flex-direction: column;
    gap: 4px;
    background: #0c151d;
  }
  .escgrph {
    font-size: 11px;
    color: #8fa9bf;
    font-weight: 600;
  }
  .escrow {
    display: flex;
    align-items: center;
    gap: 6px;
    flex-wrap: wrap;
  }
  .esclab {
    flex: 0 0 170px;
    font-size: 11px;
    color: #b9cbdb;
    display: inline-flex;
    align-items: center;
    gap: 4px;
  }
  .chg {
    font-style: normal;
    font-size: 10px;
    color: #ffd27a;
    background: #3a2f14;
    border: 1px solid #5c4a1f;
    border-radius: 3px;
    padding: 0 3px;
  }
  input.escnum {
    width: 6rem;
  }
  select.escsel {
    padding: 3px 6px;
    background: #0a1218;
    color: #cfe3f5;
    border: 1px solid #24303d;
    border-radius: 3px;
    font-size: 12px;
    max-width: 15rem;
  }
  select.escsel:disabled {
    opacity: 0.55;
  }
  .unit {
    font-size: 10px;
    color: #7e97ab;
  }
  .esctip {
    flex: 1 1 160px;
    font-size: 10px;
    color: #6e889e;
    overflow-wrap: anywhere;
  }
  .esctip.err {
    color: #ff9b9b;
  }
  .sec {
    border: 1px solid #16222d;
    border-radius: 4px;
    padding: 6px 8px;
    display: flex;
    flex-direction: column;
    gap: 5px;
  }
  .secH {
    font-size: 11px;
    color: #8fa9bf;
    font-weight: 600;
  }
  table {
    border-collapse: collapse;
    font-size: 11px;
  }
  th,
  td {
    border: 1px solid #1c2a38;
    padding: 2px 6px;
    text-align: left;
  }
  th {
    color: #8fa9bf;
    font-weight: 500;
  }
  .mono {
    font-family: ui-monospace, monospace;
  }
  .err {
    color: #ff9b9b;
  }
  .reply {
    font-size: 11px;
  }
  .okText {
    color: #9be8b4;
  }
  .badText {
    color: #ff9b9b;
  }
  .payload {
    margin-top: 2px;
    color: #cfe3f5;
    word-break: break-all;
  }
</style>
