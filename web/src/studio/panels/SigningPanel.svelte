<script lang="ts">
  /**
   * MAVLink 签名面板（proto/signing.md）：签名配置 + 实时签名状态 + 离线原始帧验签器。
   * 实时状态来自 signingFeed 单例（普通对象，不走响应式）：这里每 250 ms 镜像一次。
   * 离线验签只把 frame_hex / key_hex 随本次请求发给本机 gcsd；密钥不写入 localStorage。
   * 配置区读写 /settings 的签名子集（与 SettingsDock 同一后端口径）；不负责给飞控下发密钥。
   */
  import { onMount } from 'svelte';
  import {
    buildSigningConfigPatch,
    isValidSigningKeyHex,
    requestSigningGet,
    requestSigningVerify,
    signingBadge,
    signingState,
    signingTimestampToUnixMs,
    type SigningState,
    type SigningVerifyResult
  } from '../signingFeed';
  import { currentLocale, t } from '../../lib/i18n/lang.svelte';
  import type { MessageKey, MessageParams } from '../../lib/i18n/translate';

  const REFRESH_MS = 250;

  /** 存 key + 参数（或原样错误）而不是译文：切换语言时模板可即时更新。 */
  type UiNote = { key: MessageKey; params?: MessageParams } | { raw: string };
  function noteText(note: UiNote | null): string {
    if (note === null) return '';
    return 'raw' in note ? note.raw : t(note.key, note.params);
  }

  function snapshot(): SigningState {
    return { ...signingState };
  }

  let view = $state<SigningState>(snapshot());
  /** 徽标随状态 / locale 重新渲染（切换语言即时更新）。 */
  const badge = $derived(signingBadge(view, currentLocale()));

  interface SigningSettingsResponse {
    mavlink_signing_enabled?: boolean;
    mavlink_signing_key_set?: boolean;
    mavlink_signing_allow_unsigned?: boolean;
    mavlink_signing_link_id?: number;
    signing_reconnect?: boolean;
    ok?: boolean;
    error?: string;
  }

  interface ConfigDraft {
    enabled: boolean;
    allowUnsigned: boolean;
    linkId: number;
    keySet: boolean;
  }

  let cfg = $state<ConfigDraft>({ enabled: false, allowUnsigned: false, linkId: 0, keySet: false });
  let cfgLoaded = $state(false);
  let cfgKeyInput = $state('');
  let cfgKeyClear = $state(false);
  let cfgShowKey = $state(false);
  let cfgBusy = $state(false);
  let cfgError = $state<UiNote | null>(null);
  let cfgMsg = $state<MessageKey | ''>('');

  function token(): string {
    const u = new URLSearchParams(location.search).get('token');
    if (u !== null && u !== '') return u;
    return localStorage.getItem('rgcs.token') ?? '';
  }

  /** 读取本机 /settings 的签名子集；密钥永不回显，输入框重置为空（留空=保持不变）。 */
  async function loadConfig(clearMessage = false): Promise<void> {
    try {
      const r = await fetch('/settings');
      const j = (await r.json()) as SigningSettingsResponse;
      if (!r.ok) throw new Error(j.error ?? 'HTTP ' + String(r.status));
      const linkId =
        typeof j.mavlink_signing_link_id === 'number' && Number.isInteger(j.mavlink_signing_link_id)
          ? j.mavlink_signing_link_id
          : 0;
      cfg = {
        enabled: j.mavlink_signing_enabled === true,
        allowUnsigned: j.mavlink_signing_allow_unsigned === true,
        linkId,
        keySet: j.mavlink_signing_key_set === true
      };
      cfgKeyInput = '';
      cfgKeyClear = false;
      cfgError = null;
      if (clearMessage) cfgMsg = '';
      cfgLoaded = true;
    } catch (e) {
      cfgError = { key: 'full.full-big-c.signing.err.load', params: { e: String(e) } };
    }
  }

  async function reloadConfig(): Promise<void> {
    cfgMsg = '';
    await loadConfig(true);
  }

  /** 客户端校验（与 signingFeed 同口径），用本地化 key 存错误，切换语言可重新渲染。 */
  function draftError(): UiNote | null {
    const keyRaw = cfgKeyInput.trim();
    const linkIdValid = Number.isInteger(cfg.linkId) && cfg.linkId >= 0 && cfg.linkId <= 255;
    const willHaveKey = keyRaw !== '' || (cfg.keySet && !cfgKeyClear);
    if (cfgKeyClear && keyRaw !== '') return { key: 'full.full-big-c.signing.err.clearAndNew' };
    if (keyRaw !== '' && !isValidSigningKeyHex(keyRaw)) return { key: 'full.full-big-c.signing.err.keyInvalid' };
    if (!linkIdValid) return { key: 'full.full-big-c.signing.err.linkId' };
    if (cfg.enabled && !willHaveKey) return { key: 'full.full-big-c.signing.err.keyRequired' };
    return null;
  }

  /** 保存签名配置；只提交签名子集补丁，不触碰设置页的其它字段。 */
  async function saveConfig(): Promise<void> {
    if (cfgBusy) return;
    cfgError = null;
    cfgMsg = '';
    const invalid = draftError();
    if (invalid !== null) {
      cfgError = invalid;
      return;
    }
    const built = buildSigningConfigPatch(cfg, cfgKeyInput, cfgKeyClear, currentLocale());
    if (!built.ok) {
      cfgError = { raw: built.error };
      return;
    }
    cfgBusy = true;
    try {
      const r = await fetch('/settings', {
        method: 'POST',
        headers: { 'content-type': 'application/json', 'x-gcs-token': token() },
        body: JSON.stringify(built.patch)
      });
      const j = (await r.json()) as SigningSettingsResponse;
      if (j.ok !== true) {
        cfgError =
          j.error !== undefined && j.error !== ''
            ? { raw: j.error }
            : { key: 'full.full-big-c.signing.err.saveFailed' };
        return;
      }
      const reconnect = j.signing_reconnect === true;
      cfgKeyInput = '';
      cfgKeyClear = false;
      cfgShowKey = false;
      await loadConfig(false);
      cfgMsg = reconnect ? 'full.full-big-c.signing.msg.savedReconnect' : 'full.full-big-c.signing.msg.savedNext';
      if (view.available) requestSigningGet();
    } catch (e) {
      cfgError = { key: 'full.full-big-c.signing.err.save', params: { e: String(e) } };
    } finally {
      cfgBusy = false;
    }
  }

  onMount(() => {
    void loadConfig();
    const refresh = (): void => {
      view = snapshot();
    };
    refresh();
    const timer = window.setInterval(refresh, REFRESH_MS);
    return () => window.clearInterval(timer);
  });

  // 演示向量：密钥全为 0xA5（仅用于界面演示，绝不是任何真实飞控的密钥）。
  // 帧是一条用该密钥签名的 ATTITUDE（msgid=30，sysid=1，compid=1，link_id=7）。
  const DEMO_KEY = 'a5'.repeat(32);
  const DEMO_FRAME =
    'fd1c01000701011e000039300000cdcccc3dcdcc4cbe9a99993e0ad7233c0ad7a33c8fc2f53c227607e5e2c60b4f226929c37fb2d7';

  let frameHex = $state('');
  let keyHex = $state('');
  let showKey = $state(false);
  let busy = $state(false);
  let verifyError = $state<UiNote | null>(null);
  let result = $state<SigningVerifyResult | null>(null);

  const verdict = $derived.by(() => {
    if (result === null) return null;
    if (!result.signed) {
      return {
        tone: 'warn' as const,
        label: t('full.full-big-c.signing.verdict.unsigned.label'),
        text: t('full.full-big-c.signing.verdict.unsigned.text')
      };
    }
    if (result.valid) {
      return {
        tone: 'ok' as const,
        label: t('full.full-big-c.signing.verdict.valid.label'),
        text: t('full.full-big-c.signing.verdict.valid.text')
      };
    }
    return {
      tone: 'bad' as const,
      label: t('full.full-big-c.signing.verdict.invalid.label'),
      text: t('full.full-big-c.signing.verdict.invalid.text')
    };
  });

  const stateLabel = $derived.by(() => {
    switch (view.state) {
      case 'signed':
        return t('full.full-big-c.signing.state.signed');
      case 'unsigned':
        return t('full.full-big-c.signing.state.unsigned');
      case 'rejected':
        return t('full.full-big-c.signing.state.rejected');
      case 'waiting':
        return t('full.full-big-c.signing.state.waiting');
      default:
        return t('full.full-big-c.signing.state.disabled');
    }
  });

  function hex2(n: number): string {
    return n.toString(16).padStart(2, '0').toUpperCase();
  }

  function msgIdText(id: number): string {
    return t('full.full-big-c.signing.msgId', {
      id,
      hex: id.toString(16).toUpperCase().padStart(3, '0')
    });
  }

  function timestampText(ts: number): string {
    const ms = signingTimestampToUnixMs(ts);
    if (ms === null) return '—';
    const d = new Date(ms);
    return t('full.full-big-c.signing.timestamp.local', { time: d.toLocaleString(currentLocale(), { hour12: false }) });
  }

  function fillDemo(tamper: boolean): void {
    const bytes: string[] = DEMO_FRAME.match(/../g) ?? [];
    if (tamper) {
      // 改第一个载荷字节（第 10 字节，下标从 0 起），签名保持不变 → 必须验签失败。
      const b = parseInt(bytes[10], 16) ^ 0x01;
      bytes[10] = b.toString(16).padStart(2, '0');
    }
    frameHex = bytes.join('');
    keyHex = DEMO_KEY;
    verifyError = null;
    result = null;
  }

  function clearVerify(): void {
    frameHex = '';
    keyHex = '';
    verifyError = null;
    result = null;
  }

  async function submitVerify(): Promise<void> {
    if (busy) return;
    verifyError = null;
    result = null;
    if (frameHex.trim() === '') {
      verifyError = { key: 'full.full-big-c.signing.err.frameRequired' };
      return;
    }
    if (!isValidSigningKeyHex(keyHex)) {
      verifyError = { key: 'full.full-big-c.signing.err.keyInvalid' };
      return;
    }
    busy = true;
    try {
      result = await requestSigningVerify(frameHex, keyHex);
      view = snapshot();
    } catch (e) {
      verifyError = { raw: e instanceof Error ? e.message : String(e) };
    } finally {
      busy = false;
    }
  }
</script>

<div class="signing">
  <!-- ------------------------------------------------ 实时签名状态 -->
  <section class="card live" aria-label={t('full.full-big-c.signing.live.aria')}>
    <div class="head">
      <span class="title">{t('full.full-big-c.signing.live.title')}</span>
      <span class="badge" data-tone={badge.tone}>{badge.label}</span>
      <button
        class="mini"
        type="button"
        disabled={!view.available}
        title={t('full.full-big-c.signing.live.refreshTitle')}
        onclick={() => requestSigningGet()}
      >
        {t('full.full-big-c.signing.live.refresh')}
      </button>
    </div>

    {#if !view.available}
      <div class="notice warn">{t('full.full-big-c.signing.live.noticeDisconnected')}</div>
    {:else if !view.received}
      <div class="notice">{t('full.full-big-c.signing.live.waiting')}</div>
    {:else if !view.enabled}
      <div class="notice">
        {t('full.full-big-c.signing.live.disabledPrefix')}<b>{t('full.full-big-c.signing.live.disabledLink')}</b>{t(
          'full.full-big-c.signing.live.disabledSuffix'
        )}
      </div>
    {:else if view.error !== ''}
      <div class="notice bad">{t('full.full-big-c.signing.live.invalid', { error: view.error })}</div>
    {:else}
      <div class="notice" data-tone={view.state === 'signed' ? 'ok' : view.state === 'rejected' ? 'bad' : 'warn'}>
        {stateLabel}
      </div>
    {/if}

    <div class="facts">
      <span>{t('full.full-big-c.signing.fact.linkId')} <b>{view.received ? view.linkId : '—'}</b></span>
      <span>
        {t('full.full-big-c.signing.fact.mode')}
        <b>
          {!view.received
            ? '—'
            : !view.enabled
              ? t('full.full-big-c.signing.mode.disabled')
              : view.allowUnsigned
                ? t('full.full-big-c.signing.mode.allowUnsigned')
                : t('full.full-big-c.signing.mode.strict')}
        </b>
      </span>
      <span>
        {t('full.full-big-c.signing.fact.key')}
        <b>{view.keySet ? t('full.full-big-c.signing.key.configured') : t('full.full-big-c.signing.key.unset')}</b>
      </span>
    </div>

    <div class="counters" aria-label={t('full.full-big-c.signing.counters.aria')}>
      <div class="count">
        <span class="num" data-tone={view.rxSigned > 0 ? 'ok' : 'plain'}>{view.rxSigned}</span><span class="lbl">
          {t('full.full-big-c.signing.count.rxSigned')}
        </span><span class="sub">rx_signed</span>
      </div>
      <div class="count">
        <span class="num" data-tone={view.rxUnsigned > 0 ? 'warn' : 'plain'}>{view.rxUnsigned}</span><span class="lbl">
          {t('full.full-big-c.signing.count.rxUnsigned')}
        </span><span class="sub">rx_unsigned</span>
      </div>
      <div class="count">
        <span class="num" data-tone={view.rxBad > 0 ? 'bad' : 'plain'}>{view.rxBad}</span><span class="lbl">
          {t('full.full-big-c.signing.count.rxBad')}
        </span><span class="sub">rx_bad</span>
      </div>
      <div class="count">
        <span class="num" data-tone={view.rxRejected > 0 ? 'bad' : 'plain'}>{view.rxRejected}</span><span class="lbl">
          {t('full.full-big-c.signing.count.rxRejected')}
        </span><span class="sub">rx_rejected</span>
      </div>
      <div class="count">
        <span class="num" data-tone={view.txSigned > 0 ? 'ok' : 'plain'}>{view.txSigned}</span><span class="lbl">
          {t('full.full-big-c.signing.count.txSigned')}
        </span><span class="sub">tx_signed</span>
      </div>
    </div>

    <div class="hint">
      {t('full.full-big-c.signing.hint.livePrefix')}<code>rx_bad</code>{t('full.full-big-c.signing.hint.liveTail')}
    </div>
  </section>

  <!-- ------------------------------------------------ 签名配置 -->
  <section class="card config" aria-label={t('full.full-big-c.signing.cfg.aria')}>
    <div class="head">
      <span class="title">{t('full.full-big-c.signing.cfg.title')}</span>
      {#if cfgLoaded}
        <span class="badge" data-tone={cfg.enabled ? 'ok' : 'muted'}>
          {cfg.enabled ? t('full.full-big-c.signing.cfg.savedOn') : t('full.full-big-c.signing.cfg.savedOff')}
        </span>
      {/if}
      <button
        class="mini"
        type="button"
        disabled={cfgBusy}
        title={t('full.full-big-c.signing.cfg.reloadTitle')}
        onclick={() => void reloadConfig()}
      >
        {t('full.full-big-c.signing.cfg.reload')}
      </button>
    </div>

    {#if !cfgLoaded}
      {#if cfgError !== null}
        <div class="notice bad" role="alert">{noteText(cfgError)}</div>
      {:else}
        <div class="notice">{t('full.full-big-c.signing.cfg.loading')}</div>
      {/if}
    {:else}
      <div class="facts">
        <span>
          {t('full.full-big-c.signing.cfg.saved')}
          <b>{cfg.enabled ? t('full.full-big-c.signing.cfg.enabled') : t('full.full-big-c.signing.cfg.disabled')}</b>
        </span>
        <span>
          {t('full.full-big-c.signing.fact.key')}
          <b>{cfg.keySet ? t('full.full-big-c.signing.cfg.keySaved') : t('full.full-big-c.signing.cfg.keyUnsaved')}</b>
        </span>
        <span>Link ID <b>{cfg.linkId}</b></span>
        <span>
          {t('full.full-big-c.signing.fact.mode')}
          <b>
            {cfg.allowUnsigned
              ? t('full.full-big-c.signing.mode.allowUnsigned')
              : t('full.full-big-c.signing.cfg.strictShort')}
          </b>
        </span>
      </div>

      <div class="cfg-grid">
        <label class="cfgcheck">
          <input type="checkbox" bind:checked={cfg.enabled} disabled={cfgBusy} />
          <span>{t('full.full-big-c.signing.cfg.enableLabel')}</span>
        </label>
        <label class="cfgcheck">
          <input type="checkbox" bind:checked={cfg.allowUnsigned} disabled={cfgBusy} />
          <span>{t('full.full-big-c.signing.cfg.allowUnsignedLabel')}</span>
        </label>
      </div>

      <div class="cfg-row">
        <label class="field grow">
          <span class="flabel">{t('full.full-big-c.signing.cfg.keyLabel')}</span>
          <div class="keyrow">
            <input
              type={cfgShowKey ? 'text' : 'password'}
              bind:value={cfgKeyInput}
              disabled={cfgKeyClear || cfgBusy}
              autocomplete="off"
              spellcheck="false"
              placeholder={cfg.keySet
                ? t('full.full-big-c.signing.cfg.keyPlaceholderSet')
                : t('full.full-big-c.signing.cfg.keyPlaceholder')}
            />
            <label class="showkey">
              <input type="checkbox" bind:checked={cfgShowKey} disabled={cfgKeyClear} />
              {t('full.full-big-c.signing.show')}
            </label>
          </div>
        </label>
        <label class="field linkid">
          <span class="flabel">{t('full.full-big-c.signing.cfg.linkIdLabel')}</span>
          <input type="number" min="0" max="255" step="1" bind:value={cfg.linkId} disabled={cfgBusy} />
        </label>
      </div>

      <div class="cfg-row between">
        <label class="cfgcheck">
          <input type="checkbox" bind:checked={cfgKeyClear} disabled={cfgBusy || !cfg.keySet} />
          <span>
            {t('full.full-big-c.signing.cfg.clearKey', {
              state: cfg.keySet
                ? t('full.full-big-c.signing.cfg.stateSet')
                : t('full.full-big-c.signing.cfg.stateUnset')
            })}
          </span>
        </label>
        <div class="actions">
          <button class="primary" type="button" disabled={cfgBusy} onclick={() => void saveConfig()}>
            {cfgBusy ? t('full.full-big-c.signing.cfg.saving') : t('full.full-big-c.signing.cfg.save')}
          </button>
        </div>
      </div>

      {#if cfgError !== null}<div class="vertext cfg-err" role="alert">{noteText(cfgError)}</div>{/if}
      {#if cfgMsg !== ''}<div class="vertext cfg-ok" role="status">{t(cfgMsg)}</div>{/if}

      <div class="hint">
        {t('full.full-big-c.signing.hint.settings1')}<code>settings.json</code>{t(
          'full.full-big-c.signing.hint.settings2'
        )}<code>localStorage</code>{t('full.full-big-c.signing.hint.settings3')}<b>
          {t('full.full-big-c.signing.hint.keyBold')}
        </b>{t('full.full-big-c.signing.hint.settings4')}<code>SETUP_SIGNING</code>{t(
          'full.full-big-c.signing.hint.settings5'
        )}<code>signing-state.json</code>{t('full.full-big-c.signing.hint.settings6')}
      </div>
    {/if}
  </section>

  <!-- ------------------------------------------------ 离线原始帧验签 -->
  <section class="card verifier" aria-label={t('full.full-big-c.signing.verify.aria')}>
    <div class="head">
      <span class="title">{t('full.full-big-c.signing.verify.title')}</span>
      <span class="tag">SHA-256 / 48</span>
    </div>

    <label class="field">
      <span class="flabel">
        {t('full.full-big-c.signing.verify.frameLabelPre')}<code>FD</code>{t(
          'full.full-big-c.signing.verify.frameLabelTail'
        )}
      </span>
      <textarea
        bind:value={frameHex}
        rows="4"
        spellcheck="false"
        autocapitalize="off"
        autocomplete="off"
        placeholder={t('full.full-big-c.signing.verify.framePlaceholder')}></textarea>
    </label>

    <label class="field">
      <span class="flabel">{t('full.full-big-c.signing.verify.keyLabel')}</span>
      <div class="keyrow">
        <input
          type={showKey ? 'text' : 'password'}
          bind:value={keyHex}
          spellcheck="false"
          autocomplete="off"
          placeholder={t('full.full-big-c.signing.verify.keyPlaceholder')}
        />
        <label class="showkey">
          <input type="checkbox" bind:checked={showKey} />
          {t('full.full-big-c.signing.show')}
        </label>
      </div>
    </label>

    <div class="actions">
      <button class="primary" type="button" disabled={busy} onclick={() => void submitVerify()}>
        {busy ? t('full.full-big-c.signing.verify.busy') : t('full.full-big-c.signing.verify.submit')}
      </button>
      <button class="mini" type="button" disabled={busy} onclick={() => fillDemo(false)}>
        {t('full.full-big-c.signing.verify.fillDemo')}
      </button>
      <button class="mini" type="button" disabled={busy} onclick={() => fillDemo(true)}>
        {t('full.full-big-c.signing.verify.fillTampered')}
      </button>
      <button class="mini" type="button" disabled={busy} onclick={clearVerify}>
        {t('full.full-big-c.signing.verify.clear')}
      </button>
    </div>

    {#if verifyError !== null}
      <div class="verdict" data-tone="bad" role="alert">{t('full.full-big-c.signing.verify.requestFailed')}</div>
      <div class="vertext">{noteText(verifyError)}</div>
    {:else if verdict !== null && result !== null}
      <div class="verdict" data-tone={verdict.tone} role="status">{verdict.label}</div>
      <div class="vertext">{verdict.text}</div>
      <div class="rows">
        <div class="row">
          <span class="k">{t('full.full-big-c.signing.verify.row.sender')}</span><span class="v">
            {result.sysid} / {result.compid}
          </span>
        </div>
        <div class="row">
          <span class="k">{t('full.full-big-c.signing.verify.row.msg')}</span><span class="v">
            {msgIdText(result.msgid)} · seq {result.sequence}
          </span>
        </div>
        <div class="row">
          <span class="k">{t('full.full-big-c.signing.verify.row.payload')}</span><span class="v">
            {result.payloadLen} B · incompat 0x{hex2(result.incompatFlags)} · compat 0x{hex2(result.compatFlags)}
          </span>
        </div>
        {#if result.signed}
          <div class="row">
            <span class="k">{t('full.full-big-c.signing.verify.row.linkId')}</span><span class="v">
              {result.linkId}
            </span>
          </div>
          <div class="row">
            <span class="k">{t('full.full-big-c.signing.verify.row.timestamp')}</span><span class="v">
              {result.timestamp} ticks · {timestampText(result.timestamp)}
            </span>
          </div>
          <div class="row">
            <span class="k">{t('full.full-big-c.signing.verify.row.signature')}</span><span class="v mono">
              {result.signature}
            </span>
          </div>
          <div class="row">
            <span class="k">{t('full.full-big-c.signing.verify.row.computed')}</span>
            <span class="v mono" data-tone={result.valid ? 'ok' : 'bad'}>{result.computedSignature}</span>
          </div>
        {:else}
          <div class="row">
            <span class="k">{t('full.full-big-c.signing.verify.row.signedFlag')}</span><span class="v" data-tone="warn">
              {t('full.full-big-c.signing.verify.notSigned')}
            </span>
          </div>
        {/if}
      </div>
    {/if}

    <div class="hint">
      {t('full.full-big-c.signing.verify.hint1')}<b>{t('full.full-big-c.signing.verify.hintBold')}</b>{t(
        'full.full-big-c.signing.verify.hint2'
      )}<code>mav-core</code>{t('full.full-big-c.signing.verify.hint3')}
    </div>
  </section>
</div>

<style>
  .signing {
    display: flex;
    flex-direction: column;
    gap: 8px;
    padding: 8px;
    height: 100%;
    overflow: auto;
    color: #c9d7e2;
    font-size: 11px;
  }
  .card {
    display: flex;
    flex-direction: column;
    gap: 6px;
    padding: 8px;
    background: #0d1922;
    border: 1px solid #1b2a36;
    border-radius: 4px;
  }
  .head {
    display: flex;
    align-items: center;
    gap: 8px;
    flex-wrap: wrap;
  }
  .title {
    font-size: 12px;
    font-weight: 600;
    color: #d6e6f5;
  }
  .badge,
  .tag {
    padding: 1px 8px;
    border: 1px solid #2a3845;
    border-radius: 999px;
    font-size: 11px;
    font-weight: 600;
    color: #9db2c4;
    background: #121b24;
  }
  .tag {
    margin-left: auto;
    color: #7fd3ff;
    border-color: #23506b;
    background: #0d2230;
  }
  .badge[data-tone='ok'] {
    color: #35d07f;
    border-color: #1f6b43;
    background: #0f2419;
  }
  .badge[data-tone='warn'] {
    color: #f0b429;
    border-color: #6b5421;
    background: #241d0f;
  }
  .badge[data-tone='bad'] {
    color: #ff6b6b;
    border-color: #6b2128;
    background: #2a1216;
  }
  .notice {
    padding: 4px 7px;
    border-radius: 3px;
    border: 1px solid #24303d;
    background: #121b24;
    color: #9db2c4;
    line-height: 1.55;
  }
  .notice.warn,
  .notice[data-tone='warn'] {
    color: #f0b429;
    border-color: #4a3d1c;
    background: #1f1a0d;
  }
  .notice.bad,
  .notice[data-tone='bad'] {
    color: #ff6b6b;
    border-color: #6b2128;
    background: #2a1216;
  }
  .notice[data-tone='ok'] {
    color: #35d07f;
    border-color: #1f6b43;
    background: #0f2419;
  }
  .facts {
    display: flex;
    gap: 14px;
    flex-wrap: wrap;
    color: #6c8399;
  }
  .facts b {
    color: #cfe3f5;
    font-weight: 600;
  }
  .counters {
    display: grid;
    grid-template-columns: repeat(auto-fit, minmax(108px, 1fr));
    gap: 6px;
  }
  .count {
    display: flex;
    flex-direction: column;
    gap: 1px;
    padding: 5px 7px;
    border: 1px solid #1b2a36;
    border-radius: 3px;
    background: #0a131b;
  }
  .num {
    font-size: 18px;
    font-weight: 700;
    line-height: 1.2;
    color: #cfe3f5;
    font-variant-numeric: tabular-nums;
  }
  .num[data-tone='ok'] {
    color: #35d07f;
  }
  .num[data-tone='warn'] {
    color: #f0b429;
  }
  .num[data-tone='bad'] {
    color: #ff6b6b;
  }
  .lbl {
    color: #9db2c4;
  }
  .sub {
    color: #536b80;
    font-size: 10px;
    font-family: ui-monospace, monospace;
  }
  .hint {
    font-size: 10px;
    line-height: 1.65;
    color: #6c8399;
  }
  .hint code,
  .field code {
    font-family: ui-monospace, monospace;
    color: #8fb6d1;
  }
  .field {
    display: flex;
    flex-direction: column;
    gap: 3px;
  }
  .flabel {
    color: #8aa4bb;
    line-height: 1.45;
  }
  textarea,
  input[type='text'],
  input[type='password'],
  input[type='number'] {
    width: 100%;
    box-sizing: border-box;
    background: #081118;
    color: #d6e6f5;
    border: 1px solid #24303d;
    border-radius: 3px;
    padding: 5px 7px;
    font-size: 11px;
    font-family: ui-monospace, Consolas, monospace;
  }
  textarea {
    resize: vertical;
    min-height: 62px;
    overflow-wrap: anywhere;
    line-height: 1.5;
  }
  textarea:focus,
  input:focus {
    outline: 1px solid #3a8bb8;
    border-color: #3a8bb8;
  }
  .keyrow {
    display: flex;
    align-items: center;
    gap: 8px;
  }
  .cfg-grid {
    display: flex;
    gap: 6px 18px;
    flex-wrap: wrap;
  }
  .cfgcheck {
    display: flex;
    align-items: center;
    gap: 5px;
    color: #a9c0d3;
    line-height: 1.5;
  }
  .cfgcheck input {
    margin: 0;
    accent-color: #2f7ea8;
  }
  .cfg-row {
    display: flex;
    align-items: flex-end;
    gap: 10px;
    flex-wrap: wrap;
  }
  .cfg-row.between {
    align-items: center;
    justify-content: space-between;
  }
  .grow {
    flex: 1;
    min-width: 220px;
  }
  .linkid {
    flex: 0 0 auto;
    width: 150px;
  }
  .linkid .flabel {
    white-space: nowrap;
  }
  .cfg-err {
    color: #ff6b6b;
  }
  .cfg-ok {
    color: #35d07f;
  }
  .keyrow input {
    flex: 1;
    min-width: 0;
  }
  .showkey {
    display: flex;
    align-items: center;
    gap: 4px;
    white-space: nowrap;
    color: #8aa4bb;
  }
  .actions {
    display: flex;
    align-items: center;
    gap: 6px;
    flex-wrap: wrap;
  }
  button {
    font-size: 11px;
    border-radius: 3px;
    border: 1px solid #2a3d4e;
    background: #142230;
    color: #d6e6f5;
    padding: 4px 10px;
    cursor: pointer;
  }
  button:hover:not(:disabled) {
    background: #1b3145;
    border-color: #3a8bb8;
  }
  button:disabled {
    opacity: 0.55;
    cursor: default;
  }
  .primary {
    background: #12405c;
    border-color: #2f7ea8;
    font-weight: 600;
  }
  .primary:hover:not(:disabled) {
    background: #175575;
  }
  .mini {
    padding: 2px 8px;
    font-size: 10px;
    color: #a9c0d3;
  }
  .verdict {
    align-self: flex-start;
    padding: 2px 9px;
    border-radius: 3px;
    border: 1px solid #2a3845;
    background: #121b24;
    font-weight: 700;
    font-size: 12px;
  }
  .verdict[data-tone='ok'] {
    color: #35d07f;
    border-color: #1f6b43;
    background: #0f2419;
  }
  .verdict[data-tone='warn'] {
    color: #f0b429;
    border-color: #6b5421;
    background: #241d0f;
  }
  .verdict[data-tone='bad'] {
    color: #ff6b6b;
    border-color: #6b2128;
    background: #2a1216;
  }
  .vertext {
    color: #a9c0d3;
    line-height: 1.55;
  }
  .rows {
    display: flex;
    flex-direction: column;
    border: 1px solid #1b2a36;
    border-radius: 3px;
    background: #0a131b;
    padding: 3px 7px;
  }
  .row {
    display: flex;
    justify-content: space-between;
    align-items: baseline;
    gap: 10px;
    padding: 2px 0;
    border-bottom: 1px solid #15222d;
  }
  .row:last-child {
    border-bottom: none;
  }
  .k {
    color: #5d7486;
    white-space: nowrap;
  }
  .v {
    color: #cfe3f5;
    text-align: right;
    overflow-wrap: anywhere;
  }
  .v[data-tone='ok'] {
    color: #35d07f;
  }
  .v[data-tone='bad'] {
    color: #ff6b6b;
  }
  .v[data-tone='warn'] {
    color: #f0b429;
  }
  .mono {
    font-family: ui-monospace, Consolas, monospace;
    letter-spacing: 0.3px;
  }
</style>
