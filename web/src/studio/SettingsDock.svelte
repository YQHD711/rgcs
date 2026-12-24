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
  import { linkErrorText, parseRetryInput } from '../lib/linkUi';
  import { translate, type MessageKey, type UiLocale } from '../lib/i18n/translate';
  import { currentLocale, t } from '../lib/i18n/lang.svelte';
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
    /** `/settings` 结构化错误（D-030）：稳定码 + 参数 + 英文回退 `error` */
    error_code?: string;
    error_params?: Record<string, string | number>;
  };

  /** 前端生成的文案：存 key + 参数，切换语言时重新渲染（D-030）。 */
  type UiNote = { key: MessageKey; params?: Record<string, string | number> };
  /** 后端返回的错误：优先按 error_code 查 errors.<code> 词典，未知/旧后端回退英文 error。 */
  type ApiNote = { raw: string; code: string; params: Record<string, string | number> };
  type Note = UiNote | ApiNote;

  function noteText(n: Note | null, locale: UiLocale): string {
    if (n === null) return '';
    if ('key' in n) return translate(locale, n.key, n.params);
    const text = linkErrorText({ error: n.raw, error_code: n.code, error_params: n.params }, locale);
    return text !== '' ? text : translate(locale, 'settings.errSaveFailed');
  }

  /**
   * 候选端点输入框的占位文本。
   *
   * 用常量而不是内联字面量：`placeholder={'...'}` 会被 eslint 的
   * `svelte/no-useless-mustaches` 判为多余插值，而这串东西里有换行，
   * 写成普通 HTML 属性又会把 \n 当字面字符显示出来。
   */
  const AUTO_CONNECT_PLACEHOLDER = 'tcp:127.0.0.1:5760\nserial:COM14:115200\nudpin:0.0.0.0:14550';

  const AUTONOMY: Record<string, { hintKey: MessageKey; tone: string }> = {
    'read-only': { hintKey: 'settings.autonomy.readOnlyHint', tone: 'ok' },
    write: { hintKey: 'settings.autonomy.writeHint', tone: 'ok' },
    full: { hintKey: 'settings.autonomy.fullHint', tone: 'ok' }
  };

  let open = $state(false);
  let st = $state<Settings>({});
  /** 成功提示的形态（存枚举而不是译文，切换语言即时重渲染） */
  let msg = $state<'' | 'nochange' | 'saved' | 'savedReconnect' | 'savedNext'>('');
  let err = $state<Note | null>(null);
  /** 日志保留天数字段的就地校验/服务端错误（与其它设置项的全局错误分开显示） */
  let logRetentionErr = $state<Note | null>(null);
  let busy = $state(false);
  let copied = $state(false);
  let showAdvanced = $state(false);
  /** MAVLink 签名表单：密钥输入只在新输入时提交；留空 = 保持已保存密钥不变 */
  let signingKeyInput = $state('');
  let signingKeyClear = $state(false);
  let signingErr = $state<Note | null>(null);
  /** signingFeed 是普通对象单例：这里 2 Hz 镜像一份响应式快照给界面 */
  let signingView = $state({ ...signingState });
  /** 徽标随状态 / locale 重新渲染（切换语言即时更新，不等 500 ms 同步） */
  const signingBadgeView = $derived(signingBadge(signingView, currentLocale()));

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
  let retryErr = $state<Note | null>(null);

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
  let voiceThresholdErr = $state<Note | null>(null);

  const msgText = $derived.by((): string => {
    const locale = currentLocale();
    switch (msg) {
      case 'nochange':
        return translate(locale, 'settings.msgNochange');
      case 'saved':
        return translate(locale, 'settings.msgSaved');
      case 'savedReconnect':
        return translate(locale, 'settings.msgSaved') + ' ' + translate(locale, 'settings.msgSigningReconnect');
      case 'savedNext':
        return translate(locale, 'settings.msgSaved') + ' ' + translate(locale, 'settings.msgSigningNext');
      default:
        return '';
    }
  });
  const errText = $derived(noteText(err, currentLocale()));
  const logRetentionErrText = $derived(noteText(logRetentionErr, currentLocale()));
  const retryErrText = $derived(noteText(retryErr, currentLocale()));
  const signingErrText = $derived(noteText(signingErr, currentLocale()));
  const voiceThresholdErrText = $derived(noteText(voiceThresholdErr, currentLocale()));

  function setVoiceEnabled(enabled: boolean): void {
    voicePrefs = setVoicePrefs({ enabled });
  }

  /** 低电量阈值：只接受 5–90 的整数百分比（与 voice.ts 的规范化范围一致）。 */
  function saveVoiceThreshold(): void {
    const raw = voiceThresholdText.trim();
    const n = Number(raw);
    if (raw === '' || !Number.isInteger(n) || n < MIN_LOW_BATTERY_PCT || n > MAX_LOW_BATTERY_PCT) {
      voiceThresholdErr = {
        key: 'settings.errVoiceThreshold',
        params: { min: MIN_LOW_BATTERY_PCT, max: MAX_LOW_BATTERY_PCT }
      };
      return;
    }
    voiceThresholdErr = null;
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
      err = null;
      logRetentionErr = null;
      retryErr = null;
      signingKeyInput = '';
      signingKeyClear = false;
      signingErr = null;
    } catch (e) {
      err = { key: 'settings.errReadFailed', params: { detail: String(e) } };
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
      voiceThresholdErr = null;
    };
    window.addEventListener('rgcs:openSettings', onOpen);
    const syncSigning = (): void => {
      signingView = { ...signingState };
    };
    syncSigning();
    const signingTimer = window.setInterval(syncSigning, 500);
    return () => {
      window.removeEventListener('rgcs:openSettings', onOpen);
      window.clearInterval(signingTimer);
    };
  });

  async function save(): Promise<void> {
    err = null;
    msg = '';
    logRetentionErr = null;
    retryErr = null;
    const nextRetention: unknown = draft.log_retention_days;
    const retentionChanged = nextRetention !== st.log_retention_days;
    if (retentionChanged && !isValidRetention(nextRetention)) {
      const note: UiNote = { key: 'settings.errRetention' };
      logRetentionErr = note;
      err = note;
      return;
    }
    // 失败重试间隔：空 → null（跟随启动参数）；0 → 只试一轮；0.5–120 → 数字。非法就地报错、不提交。
    const retryParsed = parseRetryInput(retryText, currentLocale());
    if (retryParsed !== null && typeof retryParsed === 'object') {
      retryErr = { key: retryParsed.errorKey };
      err = retryErr;
      return;
    }
    // ---- MAVLink 签名：前端就地校验（后端仍会再严格校验一次）----
    signingErr = null;
    const signingKeyRaw = signingKeyInput.trim();
    const linkId = draft.mavlink_signing_link_id;
    const linkIdValid = typeof linkId === 'number' && Number.isInteger(linkId) && linkId >= 0 && linkId <= 255;
    const willHaveKey = signingKeyRaw !== '' || ((st.mavlink_signing_key_set ?? false) && !signingKeyClear);
    if (signingKeyClear && signingKeyRaw !== '') {
      signingErr = { key: 'settings.errSigningClearAndNew' };
    } else if (signingKeyRaw !== '' && !isValidSigningKeyHex(signingKeyRaw)) {
      signingErr = { key: 'settings.errSigningKeyHex' };
    } else if (!linkIdValid) {
      signingErr = { key: 'settings.errSigningLinkId' };
    } else if (draft.mavlink_signing_enabled === true && !willHaveKey) {
      signingErr = { key: 'settings.errSigningKeyRequired' };
    }
    if (signingErr !== null) {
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
      msg = 'nochange';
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
        // D-030：服务端返回 error_code + error_params（error 为英文回退）；未知码/旧后端回退 error。
        const note: ApiNote = {
          raw: j.error ?? '',
          code: j.error_code ?? '',
          params: j.error_params ?? {}
        };
        err = note;
        // 服务端拒绝保留天数/签名/重试间隔时在对应输入框旁就地显示原因
        if (retentionChanged) logRetentionErr = note;
        if (retryChanged) retryErr = note;
        if (signingChanged) signingErr = note;
      } else {
        msg = signingChanged ? (j.signing_reconnect === true ? 'savedReconnect' : 'savedNext') : 'saved';
        await load();
      }
    } catch (e) {
      err = { key: 'settings.errSaveFailedDetail', params: { detail: String(e) } };
    } finally {
      busy = false;
    }
  }
</script>

{#if open}
  <div class="drawer">
    <header>
      <strong>{t('settings.title')}</strong>
      <button class="x" onclick={() => (open = false)} title={t('settings.close')}>×</button>
    </header>

    <!-- ------------------------------------------------ MCP -->
    <section>
      <h4>{t('settings.mcp.title')}</h4>
      <label class="row">
        <input type="checkbox" bind:checked={draft.mcp_enabled} />
        <span>{t('settings.mcp.enable')}</span>
      </label>
      <p class="hint">{t('settings.mcp.hint', { count: st.tool_count ?? 15 })}</p>

      <div class="endpoint">
        <code>{mcpEndpoint()}</code>
        <button class="mini" onclick={copyEndpoint}>
          {copied ? t('settings.mcp.copied') : t('settings.mcp.copy')}
        </button>
      </div>
      <p class="hint">
        {t('settings.mcp.tokenNeed')} <code>x-gcs-token</code>{hasToken()
          ? t('settings.mcp.tokenPresent')
          : t('settings.mcp.tokenAbsent')}{t('settings.mcp.tokenWhy')}
      </p>
      <p class="kv">
        {t('settings.mcp.agentContext')}{st.agent_present
          ? t('settings.mcp.agentPresent')
          : t('settings.mcp.agentAbsent')}
      </p>

      <label class="field">
        <span>{t('settings.autonomy.label')}</span>
        <select bind:value={draft.autonomy}>
          <option value="read-only">read-only</option>
          <option value="write">write</option>
          <option value="full">full</option>
        </select>
      </label>
      {#if AUTONOMY[draft.autonomy ?? 'read-only']}
        <p class="hint" class:bad={AUTONOMY[draft.autonomy ?? 'read-only'].tone === 'bad'}>
          {t(AUTONOMY[draft.autonomy ?? 'read-only'].hintKey)}
        </p>
      {/if}
    </section>

    <!-- ------------------------------------------------ MAVLink 签名 -->
    <section>
      <h4>{t('settings.signing.title')}</h4>
      <p class="kv">
        {t('settings.signing.status')}<span class="badge {signingBadgeView.tone}">{signingBadgeView.label}</span>
      </p>
      {#if signingView.received && signingView.enabled}
        <p class="kv">
          {t('settings.signing.stats', {
            linkId: signingView.linkId,
            mode: signingView.allowUnsigned ? t('settings.signing.modeAllow') : t('settings.signing.modeStrict'),
            rxSigned: signingView.rxSigned,
            rxUnsigned: signingView.rxUnsigned,
            rxBad: signingView.rxBad,
            rxRejected: signingView.rxRejected,
            txSigned: signingView.txSigned
          })}
        </p>
      {/if}
      <label class="row">
        <input type="checkbox" bind:checked={draft.mavlink_signing_enabled} />
        <span>{t('settings.signing.enable')}</span>
      </label>
      <label class="field">
        <span>{t('settings.signing.keyLabel')}</span>
        <input
          type="password"
          autocomplete="off"
          spellcheck="false"
          bind:value={signingKeyInput}
          disabled={signingKeyClear}
          placeholder={st.mavlink_signing_key_set
            ? t('settings.signing.keyPlaceholderSet')
            : t('settings.signing.keyPlaceholderUnset')}
        />
      </label>
      <label class="row">
        <input type="checkbox" bind:checked={signingKeyClear} />
        <span>
          {t('settings.signing.clearKey')}{st.mavlink_signing_key_set
            ? t('settings.signing.currentKeySet')
            : t('settings.signing.currentKeyUnset')}
        </span>
      </label>
      <label class="field">
        <span>Link ID (0–255)</span>
        <input type="number" min="0" max="255" step="1" bind:value={draft.mavlink_signing_link_id} />
      </label>
      <label class="row">
        <input type="checkbox" bind:checked={draft.mavlink_signing_allow_unsigned} />
        <span>{t('settings.signing.allowUnsigned')}</span>
      </label>
      {#if signingErr !== null}<p class="hint bad">{signingErrText}</p>{/if}
      <p class="hint">
        {t('settings.signing.hint', {
          state: st.mavlink_signing_key_set ? t('settings.signing.keySet') : t('settings.signing.keyUnset')
        })}
      </p>
    </section>

    <!-- ------------------------------------------------ AI -->
    <section>
      <h4>{t('settings.ai.title')}</h4>
      <p class="kv" class:bad={!st.ai_key_present}>
        {t('settings.ai.keyLabel')}{st.ai_key_present ? t('settings.ai.keyConfigured') : t('settings.ai.keyMissing')}
      </p>
      <p class="hint">{t('settings.ai.keyHint')}</p>
      <pre class="env">RGCS_AI_KEY    {t('settings.ai.envRequired')}
RGCS_AI_BASE   {t('settings.ai.envOptionalDefault', { value: 'https://api.openai.com/v1' })}
RGCS_AI_MODEL  {t('settings.ai.envOptionalDefault', { value: 'gpt-4o-mini' })}</pre>

      <label class="field">
        <span>{t('settings.ai.modelLabel')}</span>
        <input bind:value={draft.ai_model} placeholder={t('settings.ai.modelPlaceholder')} />
      </label>
      <label class="field">
        <span>{t('settings.ai.endpointLabel')}</span>
        <input bind:value={draft.ai_base_url} placeholder="https://api.openai.com/v1" />
      </label>
      <p class="hint">{t('settings.ai.hint')}</p>
    </section>

    <!-- ------------------------------------------------ 界面 -->
    <section>
      <h4>{t('settings.zoom.title')}</h4>
      <div class="chips">
        {#each UI_ZOOM_CHOICES as c (c.value)}
          <button class="chip" class:on={zoomPref === c.value} onclick={() => void setZoom(c.value)}>
            {c.value === 0 ? t('settings.zoom.auto') : c.label}
          </button>
        {/each}
      </div>
      <p class="hint">
        {t('settings.zoom.hintPrefix')}<strong>{Math.round(zoomNow * 100)}%</strong>{t('settings.zoom.hintBody')}
      </p>
    </section>

    <!-- ------------------------------------------------ 语音播报 -->
    <section>
      <h4>{t('settings.voice.title')}</h4>
      <label class="row">
        <input
          type="checkbox"
          checked={voicePrefs.enabled}
          onchange={(e) => setVoiceEnabled(e.currentTarget.checked)}
        />
        <span>{t('settings.voice.enable')}</span>
      </label>
      <label class="field">
        <span>{t('settings.voice.thresholdLabel')}</span>
        <input
          type="number"
          min={MIN_LOW_BATTERY_PCT}
          max={MAX_LOW_BATTERY_PCT}
          step="1"
          value={voiceThresholdText}
          oninput={(e) => {
            voiceThresholdText = e.currentTarget.value;
            voiceThresholdErr = null;
          }}
          onchange={saveVoiceThreshold}
        />
      </label>
      {#if voiceThresholdErr !== null}<p class="hint bad">{voiceThresholdErrText}</p>{/if}
      <p class="hint">
        {t('settings.voice.hintA', { margin: DEFAULT_LOW_BATTERY_RESET_MARGIN })}<code>battery_remaining</code>{t(
          'settings.voice.hintB'
        )}
      </p>
      <p class="hint">{t('settings.voice.hint2')}</p>
    </section>

    <!-- ------------------------------------------------ 自动连接 -->
    <section>
      <h4>{t('settings.auto.title')}</h4>
      <label class="field">
        <span>{t('settings.auto.candidatesLabel')}</span>
        <textarea rows="4" spellcheck="false" bind:value={autoConnectText} placeholder={AUTO_CONNECT_PLACEHOLDER}
        ></textarea>
      </label>
      <p class="hint">{t('settings.auto.hint')}</p>

      <label class="field">
        <span>{t('settings.auto.retryLabel')}</span>
        <input
          type="number"
          min="0"
          max="120"
          step="0.5"
          placeholder={t('settings.auto.retryPlaceholder')}
          value={retryText}
          oninput={(e) => {
            retryText = e.currentTarget.value;
            retryErr = null;
          }}
        />
      </label>
      {#if retryErr !== null}<p class="hint bad">{retryErrText}</p>{/if}
      <p class="hint">{t('settings.auto.retryHint')}</p>
    </section>

    <!-- ------------------------------------------------ 推送 -->
    <section>
      <h4>{t('settings.push.title')}</h4>
      <label class="field">
        <span>{t('settings.push.hzLabel')}</span>
        <input type="number" min="1" max="120" bind:value={draft.push_hz} />
      </label>
      <p class="hint">{t('settings.push.hint')}</p>
    </section>

    <!-- ------------------------------------------------ 日志清理 -->
    <section>
      <h4>{t('settings.log.title')}</h4>
      <label class="field">
        <span>{t('settings.log.retentionLabel')}</span>
        <input
          type="number"
          min="0"
          max="3650"
          bind:value={draft.log_retention_days}
          oninput={() => (logRetentionErr = null)}
        />
      </label>
      {#if logRetentionErr !== null}<p class="hint bad">{logRetentionErrText}</p>{/if}
      <p class="hint">{t('settings.log.hint')}</p>
    </section>

    <div class="row">
      <button class="go" onclick={save} disabled={busy}>{busy ? t('settings.saving') : t('settings.save')}</button>
      {#if msgText !== ''}<span class="ok">{msgText}</span>{/if}
    </div>
    {#if errText !== ''}<p class="err">{errText}</p>{/if}

    <button class="adv" onclick={() => (showAdvanced = !showAdvanced)}>
      {showAdvanced ? t('settings.advancedHide') : t('settings.advancedShow')}
    </button>
    {#if showAdvanced}
      <p class="kv path">{t('settings.settingsFile')}{st.settings_path ?? 'data/settings.json'}</p>
      <p class="kv path">{t('settings.audit')}</p>
    {/if}
  </div>
{/if}

<button class="fab" class:on={open} onclick={() => (open = !open)} title={t('settings.title')}>⚙</button>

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
