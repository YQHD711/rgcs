<script lang="ts">
  /**
   * 设置抽屉：MCP 开关、agent 自主级别、AI 端点与模型、推流频率。
   *
   * 界面里刻意写了不少**说明文字**：这几项改错的后果不对称 ——
   * 2026-12-16 起：full 不再跳过危险动作确认（起飞/降落/转电机/command.send 任何级别都要 confirm_token）；AI 密钥写进配置文件会跟着 data/ 被同步出去。
   * 说明放在控件旁边，而不是写进 README，因为改设置的人不会去翻文档。
   *
   * 只提交**改动过的字段**（后端 POST /settings 是局部补丁语义）：
   * 少传一个字段不该把自主级别重置成 read-only。
   */
  import { onMount } from 'svelte';
  import { applyUiZoom, autoUiZoom, loadUiZoom, saveUiZoom, UI_ZOOM_CHOICES } from '../lib/uiZoom';
  import { parseRetryInput } from '../lib/linkUi';
  import {
    DEFAULT_LOW_BATTERY_RESET_MARGIN,
    MAX_LOW_BATTERY_PCT,
    MIN_LOW_BATTERY_PCT,
    loadVoicePrefs,
    setVoicePrefs
  } from './voice';
  import { isValidSigningKeyHex, normalizeSigningKeyInput, signingBadge, signingState } from './signingFeed';

  type Settings = {
    mcp_enabled?: boolean;
    autonomy?: string;
    ai_model?: string;
    ai_base_url?: string;
    push_hz?: number;
    log_retention_days?: number;
    auto_connect?: string[];
    link_retry_s?: number | null;
    agent_present?: boolean;
    tool_count?: number;
    ai_key_present?: boolean;
    settings_path?: string;
    mavlink_signing_enabled?: boolean;
    mavlink_signing_key?: string;
    mavlink_signing_key_set?: boolean;
    mavlink_signing_key_clear?: boolean;
    mavlink_signing_link_id?: number;
    mavlink_signing_allow_unsigned?: boolean;
    signing_reconnect?: boolean;
    error?: string;
  };

  /**
   * 候选端点输入框的占位文本。
   *
   * 用常量而不是内联字面量：`placeholder={'...'}` 会被 eslint 的
   * `svelte/no-useless-mustaches` 判为多余插值，而这串东西里有换行，
   * 写成普通 HTML 属性又会把 \n 当字面字符显示出来。
   */
  const AUTO_CONNECT_PLACEHOLDER = 'tcp:127.0.0.1:5760\nserial:COM14:115200\nudpin:0.0.0.0:14550';

  const AUTONOMY: Record<string, { label: string; hint: string; tone: string }> = {
    'read-only': {
      label: 'read-only',
      hint: '只读工具随时可用；起飞、降落、解锁、电机测试这些会要一个 60 秒有效的一次性令牌，由人在站内点确认。默认值。',
      tone: 'ok'
    },
    write: {
      label: 'write',
      hint: '与 read-only 相同：参数写入、切链路放行；危险动作仍要人工确认（所有级别都不能跳过）。',
      tone: 'ok'
    },
    full: {
      label: 'full',
      hint: '不再跳过危险确认：2026-12-16 起 guided.goto / actuator.test / command.send 在 full 下也必须有一次性 confirm_token；仅保留这一档兼容旧设置。急停可用 actuator.stop_all / cancel_command。',
      tone: 'ok'
    }
  };

  let open = $state(false);
  let st = $state<Settings>({});
  let msg = $state('');
  let err = $state('');
  /** 日志保留天数字段的就地校验/服务端错误（与其它设置项的全局错误分开显示） */
  let logRetentionErr = $state('');
  let busy = $state(false);
  let copied = $state(false);
  let showAdvanced = $state(false);
  /** MAVLink 签名表单：密钥输入只在新输入时提交；留空 = 保持已保存密钥不变 */
  let signingKeyInput = $state('');
  let signingKeyClear = $state(false);
  let signingErr = $state('');
  /** signingFeed 是普通对象单例：这里 2 Hz 镜像一份响应式快照给界面 */
  let signingView = $state({ ...signingState, badge: signingBadge(signingState) });

  // 编辑副本：只有真的点「保存」才写回，避免边输入边落盘
  let draft = $state<Settings>({});

  /**
   * 自动连接的候选端点，编辑态用**多行文本**（一行一个）。
   *
   * 存进 settings.json 是数组；这里用文本是因为现场改法是「从别的地方粘一串过来」，
   * 一行一个比一排小输入框好用得多。空 = 用内置默认表。
   */
  let autoConnectText = $state('');

  /** 失败重试间隔输入（秒）：空 = 跟随启动参数（后端 null）；0 = 只试一轮 */
  let retryText = $state('');
  let retryErr = $state('');

  // 界面缩放：**不走后端 settings**，只存本机 localStorage（见 lib/uiZoom.ts）。
  // 它跟飞控无关，跟着 data/ 被同步到 iPad 上反而是错的。
  let zoomPref = $state(loadUiZoom());
  let zoomNow = $state(1);

  async function setZoom(v: number): Promise<void> {
    zoomPref = v;
    saveUiZoom(v);
    zoomNow = await applyUiZoom(v);
  }

  // 语音播报：与界面缩放一样只存本机 localStorage（见 studio/voice.ts），不进后端 settings。
  // 控件改动立即落盘并经 onVoicePrefsChange 通知 App 里的语音引擎生效，不跟「保存」按钮走。
  const voiceInitial = loadVoicePrefs();
  let voicePrefs = $state(voiceInitial);
  let voiceThresholdText = $state(String(voiceInitial.lowBatteryPct));
  let voiceThresholdErr = $state('');

  function setVoiceEnabled(enabled: boolean): void {
    voicePrefs = setVoicePrefs({ enabled });
  }

  /** 低电量阈值：只接受 5–90 的整数百分比（与 voice.ts 的规范化范围一致）。 */
  function saveVoiceThreshold(): void {
    const raw = voiceThresholdText.trim();
    const n = Number(raw);
    if (raw === '' || !Number.isInteger(n) || n < MIN_LOW_BATTERY_PCT || n > MAX_LOW_BATTERY_PCT) {
      voiceThresholdErr = '低电量阈值必须是 ' + MIN_LOW_BATTERY_PCT + '–' + MAX_LOW_BATTERY_PCT + ' 的整数百分比';
      return;
    }
    voiceThresholdErr = '';
    voicePrefs = setVoicePrefs({ lowBatteryPct: n });
    voiceThresholdText = String(voicePrefs.lowBatteryPct);
  }

  function token(): string {
    const u = new URLSearchParams(location.search).get('token');
    if (u !== null && u !== '') return u;
    return localStorage.getItem('rgcs.token') ?? '';
  }

  const mcpEndpoint = (): string => location.origin + '/mcp';
  const hasToken = (): boolean => token() !== '';

  async function copyEndpoint(): Promise<void> {
    try {
      await navigator.clipboard.writeText(mcpEndpoint());
      copied = true;
      setTimeout(() => (copied = false), 1500);
    } catch {
      copied = false;
    }
  }

  /** 保留天数只接受 0..3650 的整数（0 = 关闭）；number 输入框清空时运行期可能是 null/'' */
  function isValidRetention(v: unknown): v is number {
    return typeof v === 'number' && Number.isInteger(v) && v >= 0 && v <= 3650;
  }

  async function load(): Promise<void> {
    try {
      const r = await fetch('/settings');
      const j = (await r.json()) as Settings;
      st = j;
      draft = { ...j };
      autoConnectText = (j.auto_connect ?? []).join('\n');
      retryText = typeof j.link_retry_s === 'number' ? String(j.link_retry_s) : '';
      err = '';
      logRetentionErr = '';
      retryErr = '';
      signingKeyInput = '';
      signingKeyClear = false;
      signingErr = '';
    } catch (e) {
      err = '读取设置失败：' + String(e);
    }
  }

  onMount(() => {
    void load();
    // 实际值由 main.ts 已经应用过一次，这里只把显示值取回来
    zoomNow = zoomPref > 0 ? zoomPref : autoUiZoom();

    // 别处（连接面板的「改候选表」）要打开设置抽屉时派发这个事件：
    // 两边各持一份 open 状态，跨组件直接改 prop 会绕开 Svelte 的状态归属。
    const onOpen = (): void => {
      open = true;
      void load();
      voicePrefs = loadVoicePrefs();
      voiceThresholdText = String(voicePrefs.lowBatteryPct);
      voiceThresholdErr = '';
    };
    window.addEventListener('rgcs:openSettings', onOpen);
    const syncSigning = (): void => {
      signingView = { ...signingState, badge: signingBadge(signingState) };
    };
    syncSigning();
    const signingTimer = window.setInterval(syncSigning, 500);
    return () => {
      window.removeEventListener('rgcs:openSettings', onOpen);
      window.clearInterval(signingTimer);
    };
  });

  async function save(): Promise<void> {
    err = '';
    msg = '';
    logRetentionErr = '';
    retryErr = '';
    const nextRetention: unknown = draft.log_retention_days;
    const retentionChanged = nextRetention !== st.log_retention_days;
    if (retentionChanged && !isValidRetention(nextRetention)) {
      logRetentionErr = '保留天数必须是 0–3650 的整数（0 = 关闭）';
      err = logRetentionErr;
      return;
    }
    // 失败重试间隔：空 → null（跟随启动参数）；0 → 只试一轮；0.5–120 → 数字。非法就地报错、不提交。
    const retryParsed = parseRetryInput(retryText);
    if (retryParsed !== null && typeof retryParsed === 'object') {
      retryErr = retryParsed.error;
      err = retryErr;
      return;
    }
    // ---- MAVLink 签名：前端就地校验（后端仍会再严格校验一次）----
    signingErr = '';
    const signingKeyRaw = signingKeyInput.trim();
    const linkId = draft.mavlink_signing_link_id;
    const linkIdValid = typeof linkId === 'number' && Number.isInteger(linkId) && linkId >= 0 && linkId <= 255;
    const willHaveKey = signingKeyRaw !== '' || ((st.mavlink_signing_key_set ?? false) && !signingKeyClear);
    if (signingKeyClear && signingKeyRaw !== '') {
      signingErr = '清除已保存的密钥时不要同时填写新密钥';
    } else if (signingKeyRaw !== '' && !isValidSigningKeyHex(signingKeyRaw)) {
      signingErr = '签名密钥必须是 64 位十六进制（0-9 a-f，可含 A-F），且不能全为 0';
    } else if (!linkIdValid) {
      signingErr = 'Link ID 必须是 0–255 的整数';
    } else if (draft.mavlink_signing_enabled === true && !willHaveKey) {
      signingErr = '启用签名前需先设置 64 位十六进制密钥（不能同时清除已保存的密钥）';
    }
    if (signingErr !== '') {
      err = signingErr;
      return;
    }
    let signingChanged = false;
    let retryChanged = false;
    busy = true;
    const patch: Settings = {};
    if (draft.mcp_enabled !== st.mcp_enabled) patch.mcp_enabled = draft.mcp_enabled;
    if (draft.autonomy !== st.autonomy) patch.autonomy = draft.autonomy;
    if (draft.ai_model !== st.ai_model) patch.ai_model = draft.ai_model;
    if (draft.ai_base_url !== st.ai_base_url) patch.ai_base_url = draft.ai_base_url;
    if (draft.push_hz !== st.push_hz) patch.push_hz = draft.push_hz;
    if (retentionChanged) {
      patch.log_retention_days = nextRetention as number;
    }
    // 自动连接：文本 → 数组，只有真的改了才提交（后端是整表替换语义）
    const autoList = autoConnectText
      .split('\n')
      .map((s) => s.trim())
      .filter((s) => s !== '');
    const autoPrev = st.auto_connect ?? [];
    if (JSON.stringify(autoList) !== JSON.stringify(autoPrev)) patch.auto_connect = autoList;
    // 失败重试间隔：只提交改动过的（number 或 null，null = 跟随启动参数）
    const retryPrev = st.link_retry_s ?? null;
    if (retryParsed !== retryPrev) {
      patch.link_retry_s = retryParsed;
      retryChanged = true;
    }
    // 签名配置：只提交改动过的字段；密钥留空表示保持不变，勾选「清除」才清空。
    if (draft.mavlink_signing_enabled !== st.mavlink_signing_enabled) {
      patch.mavlink_signing_enabled = draft.mavlink_signing_enabled === true;
    }
    if ((draft.mavlink_signing_allow_unsigned ?? false) !== (st.mavlink_signing_allow_unsigned ?? false)) {
      patch.mavlink_signing_allow_unsigned = draft.mavlink_signing_allow_unsigned === true;
    }
    if (linkId !== st.mavlink_signing_link_id) patch.mavlink_signing_link_id = linkId as number;
    if (signingKeyClear) {
      patch.mavlink_signing_key_clear = true;
    } else if (signingKeyRaw !== '') {
      patch.mavlink_signing_key = normalizeSigningKeyInput(signingKeyRaw);
    }
    signingChanged = [
      'mavlink_signing_enabled',
      'mavlink_signing_allow_unsigned',
      'mavlink_signing_link_id',
      'mavlink_signing_key',
      'mavlink_signing_key_clear'
    ].some((k) => (patch as Record<string, unknown>)[k] !== undefined);
    if (Object.keys(patch).length === 0) {
      msg = '没有改动';
      busy = false;
      return;
    }
    try {
      const r = await fetch('/settings', {
        method: 'POST',
        headers: { 'content-type': 'application/json', 'x-gcs-token': token() },
        body: JSON.stringify(patch)
      });
      const j = (await r.json()) as Settings & { ok?: boolean };
      if (j.ok !== true) {
        err = j.error ?? '保存失败';
        // 服务端拒绝保留天数时在对应输入框旁就地显示原因
        if (retentionChanged) logRetentionErr = err;
        if (retryChanged) retryErr = err;
        if (signingChanged) signingErr = err;
      } else {
        const signingNote = signingChanged
          ? j.signing_reconnect === true
            ? '签名配置已保存：后端正在自动重连链路，重连完成后生效。'
            : '签名配置已保存：将在下一次建链/重连后生效。'
          : '';
        msg =
          '已保存。MCP 开关与自主级别立即生效；推流频率要重启 gcsd；自动连接的候选表与失败重试间隔在下一轮建链/重试时生效；日志保留天数立即生效。' +
          (signingNote !== '' ? ' ' + signingNote : '');
        await load();
      }
    } catch (e) {
      err = '保存失败：' + String(e);
    } finally {
      busy = false;
    }
  }
</script>

{#if open}
  <div class="drawer">
    <header>
      <strong>设置</strong>
      <button class="x" onclick={() => (open = false)} title="收起">×</button>
    </header>

    <!-- ------------------------------------------------ MCP -->
    <section>
      <h4>MCP 服务</h4>
      <label class="row">
        <input type="checkbox" bind:checked={draft.mcp_enabled} />
        <span>对外提供 /mcp</span>
      </label>
      <p class="hint">
        开启后外部 agent（Claude Code / Codex CLI / 自建编排器）可以调用
        {st.tool_count ?? 15} 个工具：读快照与日志、查改参数、切链路、发命令。 关闭后该端点直接返回 404，站内其它功能不受影响。
      </p>

      <div class="endpoint">
        <code>{mcpEndpoint()}</code>
        <button class="mini" onclick={copyEndpoint}>{copied ? '已复制' : '复制'}</button>
      </div>
      <p class="hint">
        请求头需要 <code>x-gcs-token</code>{hasToken()
          ? '（本页地址里带了 token）'
          : '（当前未设 token，仅回环可用）'}。 token 放在请求头而不是 URL 参数：客户端会把 URL
        写进它的配置文件并可能同步到云端。
      </p>
      <p class="kv">agent 上下文：{st.agent_present ? '已挂载（能读实时遥测）' : '未挂载（只读离线数据）'}</p>

      <label class="field">
        <span>自主级别</span>
        <select bind:value={draft.autonomy}>
          <option value="read-only">read-only</option>
          <option value="write">write</option>
          <option value="full">full</option>
        </select>
      </label>
      {#if AUTONOMY[draft.autonomy ?? 'read-only']}
        <p class="hint" class:bad={AUTONOMY[draft.autonomy ?? 'read-only'].tone === 'bad'}>
          {AUTONOMY[draft.autonomy ?? 'read-only'].hint}
        </p>
      {/if}
    </section>

    <!-- ------------------------------------------------ MAVLink 签名 -->
    <section>
      <h4>MAVLink 签名</h4>
      <p class="kv">
        运行状态：<span class="badge {signingView.badge.tone}">{signingView.badge.label}</span>
      </p>
      {#if signingView.received && signingView.enabled}
        <p class="kv">
          Link ID {signingView.linkId} · {signingView.allowUnsigned ? '放行未签名帧' : '严格模式（拒收未签名帧）'} · 收到签名帧
          {signingView.rxSigned} · 未签名 {signingView.rxUnsigned} · 坏签名/重放 {signingView.rxBad} · 拒收 {signingView.rxRejected}
          · 已签发送 {signingView.txSigned}
        </p>
      {/if}
      <label class="row">
        <input type="checkbox" bind:checked={draft.mavlink_signing_enabled} />
        <span>启用 MAVLink v2 消息签名</span>
      </label>
      <label class="field">
        <span>密钥（64 位 hex）</span>
        <input
          type="password"
          autocomplete="off"
          spellcheck="false"
          bind:value={signingKeyInput}
          disabled={signingKeyClear}
          placeholder={st.mavlink_signing_key_set ? '已设置，留空保持不变' : '64 位十六进制（32 字节）'}
        />
      </label>
      <label class="row">
        <input type="checkbox" bind:checked={signingKeyClear} />
        <span>清除已保存的密钥（当前{st.mavlink_signing_key_set ? '已设置' : '未设置'}）</span>
      </label>
      <label class="field">
        <span>Link ID (0–255)</span>
        <input type="number" min="0" max="255" step="1" bind:value={draft.mavlink_signing_link_id} />
      </label>
      <label class="row">
        <input type="checkbox" bind:checked={draft.mavlink_signing_allow_unsigned} />
        <span>允许未签名帧（含 MAVLink v1，兼容尚未配置密钥的飞控）</span>
      </label>
      {#if signingErr !== ''}<p class="hint bad">{signingErr}</p>{/if}
      <p class="hint">
        默认关闭。启用后地面站出站帧一律为 MAVLink v2 签名帧，入站签名帧按 crate 语义验签并防流内重放。 密钥只保存在本机
        settings.json，界面与状态帧都不回显（当前：{st.mavlink_signing_key_set ? '已设置' : '未设置'}）；
        留空保存表示保持不变。 开启签名后默认<strong>
          严格模式
        </strong>（不允许未签名帧）：飞控未配置同一密钥时，其遥测与心跳会被拒收， 链路可能因 「5
        秒无心跳」反复重连。首连未配置密钥的飞控可显式勾选「允许未签名帧」逐步启用，但这会让未签名注入被放行，安全性降低。
        飞控端必须配置同一 32 字节密钥；Link ID 是本地面站出站帧的链路标识。
        保存后若链路已连接，后端会自动重连一次使配置生效；
        未连接（断开/回放）时在下一次建链生效。时间戳水位持久化在数据目录的 signing-state.json，重启/时钟回退时不回退。
        签名只做来源认证与完整性校验：不加密遥测，也不能替代飞控端的安全配置。
      </p>
    </section>

    <!-- ------------------------------------------------ AI -->
    <section>
      <h4>站内 AI</h4>
      <p class="kv" class:bad={!st.ai_key_present}>
        密钥：{st.ai_key_present ? '已在环境变量里配置' : '未配置 —— 站内 AI 会返回 503，MCP 工具不受影响'}
      </p>
      <p class="hint">
        密钥只能从环境变量读，本页不提供输入框：写进 data/settings.json 会让它跟着 data/
        一起被同步、备份、发出去。设置完重启 gcsd：
      </p>
      <pre class="env">RGCS_AI_KEY   必填
RGCS_AI_BASE  可选，默认 https://api.openai.com/v1
RGCS_AI_MODEL 可选，默认 gpt-4o-mini</pre>

      <label class="field">
        <span>模型</span>
        <input bind:value={draft.ai_model} placeholder="留空 = 用环境变量或默认" />
      </label>
      <label class="field">
        <span>端点</span>
        <input bind:value={draft.ai_base_url} placeholder="https://api.openai.com/v1" />
      </label>
      <p class="hint">
        回答问题前后端会先跑 tuning.analyze 与 log.brief，把结果整块交给模型；
        模型只做叙述，数字都由工具算。回答下面能展开「模型看到的依据」。
      </p>
    </section>

    <!-- ------------------------------------------------ 界面 -->
    <section>
      <h4>界面缩放</h4>
      <div class="chips">
        {#each UI_ZOOM_CHOICES as c (c.value)}
          <button class="chip" class:on={zoomPref === c.value} onclick={() => void setZoom(c.value)}>
            {c.label}
          </button>
        {/each}
      </div>
      <p class="hint">
        当前生效 <strong>{Math.round(zoomNow * 100)}%</strong>。整套 UI 是按 11–12px 排的密集仪表盘， 在 2560
        宽这类大屏上（系统缩放 100%）11px 就是 11 个物理像素，看着像针尖。 「自动」以 1920 宽为
        100%，屏越宽按比例放大、**封顶 125%**（2560 → 125%）。 原生窗口里走 WebView2 的 ZoomFactor，它会同时抬高
        devicePixelRatio， HUD/地图/曲线这些 canvas 会按新 DPR 重绘 —— 放大但不糊。 浏览器标签页里退化成 CSS
        zoom（会略糊）。选择只存本机，不影响别的设备。
      </p>
    </section>

    <!-- ------------------------------------------------ 语音播报 -->
    <section>
      <h4>语音播报</h4>
      <label class="row">
        <input
          type="checkbox"
          checked={voicePrefs.enabled}
          onchange={(e) => setVoiceEnabled(e.currentTarget.checked)}
        />
        <span>启用事件语音播报</span>
      </label>
      <label class="field">
        <span>低电量阈值 (%)</span>
        <input
          type="number"
          min={MIN_LOW_BATTERY_PCT}
          max={MAX_LOW_BATTERY_PCT}
          step="1"
          value={voiceThresholdText}
          oninput={(e) => {
            voiceThresholdText = e.currentTarget.value;
            voiceThresholdErr = '';
          }}
          onchange={saveVoiceThreshold}
        />
      </label>
      {#if voiceThresholdErr !== ''}<p class="hint bad">{voiceThresholdErr}</p>{/if}
      <p class="hint">
        默认关闭。修改立即生效，只保存在本机浏览器（不进 gcsd 设置）。
        开启后播报：飞控链路丢失/恢复、飞行器解锁/上锁、飞行模式切换、低电量（低于阈值只报一次，回升到阈值以上
        {DEFAULT_LOW_BATTERY_RESET_MARGIN} 个百分点后才重新布防），以及错误级（ERROR 及更严重）的飞控 STATUSTEXT 消息。 低电量使用遥测字段
        <code>battery_remaining</code>；飞控未上报有效百分比时不会告警。
      </p>
      <p class="hint">部分浏览器要求先与页面交互一次才允许发声；部分系统未安装中文语音包，朗读会回落到系统默认语音。</p>
    </section>

    <!-- ------------------------------------------------ 自动连接 -->
    <section>
      <h4>自动连接</h4>
      <label class="field">
        <span>候选端点</span>
        <textarea rows="4" spellcheck="false" bind:value={autoConnectText} placeholder={AUTO_CONNECT_PLACEHOLDER}
        ></textarea>
      </label>
      <p class="hint">
        每行一个端点：<code>tcp:主机:端口</code> / <code>udpin:0.0.0.0:14550</code> /
        <code>serial:COM14:115200</code> / <code>btle:设备名</code>。
        <strong>留空 = 纯自动枚举</strong>：本机每个串口（115200/57600）+ TCP 5760/5763/5762 + UDP 14550
        全都试一遍。填了的话这些端点<strong>排在最前面先试</strong>，其余端口<strong>仍会自动枚举</strong>
        —— 换口、插新板子都不用回来改这里（同一个串口只试一次）。 代价是插了十几个 COM 口的机器上每次重连要多探一轮；想秒连就把在用的那两三条写在最上面。
        下一次建链（重连 / 换数据源 / 重启）生效；解析不了的项会被丢掉。
      </p>

      <label class="field">
        <span>失败重试间隔（秒）</span>
        <input
          type="number"
          min="0"
          max="120"
          step="0.5"
          placeholder="留空跟随启动参数（默认 3 秒）"
          value={retryText}
          oninput={(e) => {
            retryText = e.currentTarget.value;
            retryErr = '';
          }}
        />
      </label>
      {#if retryErr !== ''}<p class="hint bad">{retryErr}</p>{/if}
      <p class="hint">0 = 只试一轮；留空跟随启动参数（默认 3 秒）；范围 0 或 0.5–120。 保存后，下一轮建链/重试生效。</p>
    </section>

    <!-- ------------------------------------------------ 推送 -->
    <section>
      <h4>数据推送</h4>
      <label class="field">
        <span>帧频率 (Hz)</span>
        <input type="number" min="1" max="120" bind:value={draft.push_hz} />
      </label>
      <p class="hint">
        影响遥测帧的推送频率（1–120 Hz，越界会归到 20）。**改完要重启 gcsd** —— 推送任务在启动时就按这个值建好了。
      </p>
    </section>

    <!-- ------------------------------------------------ 日志清理 -->
    <section>
      <h4>日志清理</h4>
      <label class="field">
        <span>保留天数</span>
        <input
          type="number"
          min="0"
          max="3650"
          bind:value={draft.log_retention_days}
          oninput={() => (logRetentionErr = '')}
        />
      </label>
      {#if logRetentionErr !== ''}<p class="hint bad">{logRetentionErr}</p>{/if}
      <p class="hint">
        <strong>0 = 关闭（默认）</strong>。开启后启动时清一次，之后每 24 小时检查一次；只清日志目录里的
        <code>.bin</code> / <code>.ulg</code> / <code>.tlog</code> / <code>.mcap</code>，正在解析的文件不动。
        日志面板也可以手动「先预览再清理」。
      </p>
    </section>

    <div class="row">
      <button class="go" onclick={save} disabled={busy}>{busy ? '保存中…' : '保存'}</button>
      {#if msg !== ''}<span class="ok">{msg}</span>{/if}
    </div>
    {#if err !== ''}<p class="err">{err}</p>{/if}

    <button class="adv" onclick={() => (showAdvanced = !showAdvanced)}>
      {showAdvanced ? '收起文件与路径' : '文件与路径'}
    </button>
    {#if showAdvanced}
      <p class="kv path">设置文件：{st.settings_path ?? 'data/settings.json'}</p>
      <p class="kv path">审计记录：同目录下 agent-audit.jsonl（每次工具调用一行）</p>
    {/if}
  </div>
{/if}

<button class="fab" class:on={open} onclick={() => (open = !open)} title="设置">⚙</button>

<style>
  .fab {
    position: fixed;
    right: 74px;
    bottom: 18px;
    z-index: 60;
    width: 46px;
    height: 46px;
    border-radius: 23px;
    border: 1px solid #1d3a52;
    background: #0f2233;
    color: #9fc0d6;
    font:
      18px/1 system-ui,
      sans-serif;
    cursor: pointer;
    box-shadow: 0 4px 14px #0008;
  }
  .fab.on {
    background: #16405e;
    color: #dff1ff;
  }
  /* 横屏手机：与 AiDock 一样缩到 38 px，两个钮并排贴右下（理由见 AiDock） */
  @media (max-height: 520px) {
    .fab {
      width: 38px;
      height: 38px;
      right: 56px;
      bottom: 10px;
      border-radius: 19px;
      font-size: 15px;
      opacity: 0.9;
    }
    .drawer {
      right: 10px;
      bottom: 54px;
      max-height: min(84vh, 720px);
    }
  }
  .drawer {
    position: fixed;
    right: 18px;
    bottom: 76px;
    z-index: 60;
    width: min(460px, calc(100vw - 36px));
    max-height: min(78vh, 720px);
    overflow: auto;
    display: flex;
    flex-direction: column;
    gap: 10px;
    padding: 12px;
    border-radius: 10px;
    border: 1px solid #1d3a52;
    background: #0b1723;
    color: #cfe3f3;
    font:
      13px/1.55 system-ui,
      sans-serif;
    box-shadow: 0 12px 40px #000a;
  }
  header {
    display: flex;
    align-items: center;
  }
  header strong {
    flex: 1;
  }
  .x {
    background: none;
    border: none;
    color: #7d97ab;
    font-size: 18px;
    cursor: pointer;
    line-height: 1;
  }
  section {
    border-top: 1px solid #142533;
    padding-top: 8px;
  }
  /* 自动连接的候选表：等宽字体 + 可纵向拉，几行端点一眼能对齐 */
  .field textarea {
    width: 100%;
    resize: vertical;
    padding: 5px 7px;
    border: 1px solid #1d3a52;
    border-radius: 4px;
    background: #0a1620;
    color: #cfe3f3;
    font:
      12px/1.5 ui-monospace,
      monospace;
  }
  /* 界面缩放的档位条：横排等宽，太窄时自动换行 */
  .chips {
    display: flex;
    flex-wrap: wrap;
    gap: 5px;
    margin-bottom: 4px;
  }
  .chip {
    padding: 3px 8px;
    border-radius: 5px;
    border: 1px solid #1d3a52;
    background: #0e1e2c;
    color: #9fc0d6;
    font-size: 12px;
    cursor: pointer;
  }
  .chip.on {
    background: #16405e;
    border-color: #2f6f9e;
    color: #dff1ff;
  }
  h4 {
    margin: 0 0 6px;
    font-size: 12px;
    font-weight: 600;
    color: #7fc9ff;
    letter-spacing: 0.04em;
  }
  .field {
    display: grid;
    grid-template-columns: 92px 1fr;
    align-items: center;
    gap: 8px;
    margin: 6px 0 2px;
  }
  .field span {
    color: #8aa4bb;
    font-size: 12px;
  }
  input[type='text'],
  input:not([type]),
  input[type='number'],
  input[type='password'],
  select {
    width: 100%;
    box-sizing: border-box;
    background: #071019;
    border: 1px solid #1d3a52;
    border-radius: 6px;
    color: #dff1ff;
    font: inherit;
    padding: 5px 8px;
  }
  .row {
    display: flex;
    align-items: center;
    gap: 8px;
  }
  .kv {
    margin: 4px 0;
    font-size: 11.5px;
    color: #7d97ab;
  }
  .kv.path {
    word-break: break-all;
    opacity: 0.75;
  }
  .kv.bad {
    color: #f0a85a;
  }
  .badge {
    display: inline-block;
    padding: 1px 7px;
    border-radius: 4px;
    border: 1px solid #1d3a52;
    font-size: 11.5px;
    line-height: 1.5;
  }
  .badge.ok {
    color: #7fe0a0;
    border-color: #246042;
    background: #0d2419;
  }
  .badge.warn {
    color: #f0c06a;
    border-color: #6a4f24;
    background: #241b0d;
  }
  .badge.bad {
    color: #f09a9a;
    border-color: #6a2b2b;
    background: #260f0f;
  }
  .badge.muted {
    color: #8aa4bb;
  }
  .hint {
    margin: 4px 0 6px;
    font-size: 11.5px;
    line-height: 1.6;
    color: #6f8ba1;
  }
  .hint.bad {
    color: #f0a85a;
  }
  .hint code,
  .endpoint code {
    background: #14202c;
    padding: 0 3px;
    border-radius: 3px;
    font:
      11px/1.4 ui-monospace,
      monospace;
    color: #9fc0d6;
  }
  .endpoint {
    display: flex;
    align-items: center;
    gap: 8px;
    background: #071019;
    border: 1px solid #1d3a52;
    border-radius: 6px;
    padding: 5px 8px;
    margin: 4px 0;
  }
  .endpoint code {
    flex: 1;
    background: none;
    padding: 0;
    word-break: break-all;
  }
  .mini {
    background: #16324a;
    border: 1px solid #24506f;
    color: #cfe3f3;
    border-radius: 5px;
    padding: 2px 8px;
    font:
      11px/1.4 system-ui,
      sans-serif;
    cursor: pointer;
    white-space: nowrap;
  }
  .env {
    margin: 4px 0 6px;
    padding: 6px 8px;
    background: #071019;
    border: 1px solid #17324a;
    border-radius: 6px;
    font:
      11px/1.5 ui-monospace,
      monospace;
    color: #9fc0d6;
    overflow-x: auto;
  }
  .ok {
    font-size: 12px;
    color: #7fe0a0;
  }
  .err {
    margin: 0;
    color: #f09a9a;
  }
  .go {
    background: #1b4a6b;
    border: 1px solid #2a6b96;
    color: #dff1ff;
    border-radius: 6px;
    padding: 6px 14px;
    cursor: pointer;
    font: inherit;
  }
  .go:disabled {
    opacity: 0.5;
  }
  .adv {
    align-self: flex-start;
    background: none;
    border: none;
    color: #6fb3e0;
    cursor: pointer;
    padding: 0;
    font: inherit;
    text-decoration: underline;
    text-decoration-color: #2a4d66;
  }
</style>
