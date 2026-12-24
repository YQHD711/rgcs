<script lang="ts">
  /**
   * 机架选择页（对标 QGC 的 Airframe 页）。
   *
   * 两边的做法**根本不是同一个概念**，所以页面长这样：
   *
   *   ArduPilot  **FRAME_CLASS + FRAME_TYPE 两个枚举**：
   *              CLASS 是几个电机（四轴/六轴/八轴/直升机…），TYPE 是布局（X / + / H / V…）。
   *              两个值都在 pdef 里有完整枚举，所以都是下拉。
   *   PX4        **SYS_AUTOSTART 一个整数**（机架编号，几百个取值，固件元数据里没有
   *              枚举表），加 SYS_AUTOCONFIG（是否按机架自动配默认参数）。
   *              它不是下拉能解决的：编号表在 PX4 的机架参考文档里，不在参数元数据里。
   *              所以这里给数值输入 + 图示（用来核对「你选出来的机架长得对不对」）。
   *
   * 改机架是**重动作**：改完必须重新校准加速度计/罗盘，并逐个确认电机编号与转向。
   * 因此写入前会要求勾选确认，页面上也有常驻警告。
   */
  import { onMount } from 'svelte';
  import { enumText, t } from '../../lib/i18n/lang.svelte';
  import type { MessageKey } from '../../lib/i18n/translate';
  import { acquireParams, getParamMeta, getParamValue, paramsState, submitWrite, writeStateOf } from '../paramsFeed';
  import { isPx4Now } from '../autopilotStore.svelte';
  import { PX4_AIRFRAME } from '../../lib/paramNames';
  // 机架编号表由 PX4 的 airframes 定义文件生成（SYS_AUTOSTART 没有枚举，只能静态表）
  import { PX4_AIRFRAMES } from '../../lib/px4Airframes';

  const REFRESH_MS = 500;
  const px4 = $derived(isPx4Now());

  /** 写入提示：存 key(+params) 以便切换语言后重新渲染。 */
  type UiText = { key: MessageKey; params?: Record<string, string | number> };
  function uiText(x: UiText | null): string {
    return x === null ? '' : t(x.key, x.params);
  }

  let armed = $state(false);
  let lastWrite = $state<UiText | null>(null);
  let frameClass = $state<number | null>(null);
  let frameType = $state<number | null>(null);
  let autoStart = $state<number | null>(null);

  function setParam(name: string, value: number): void {
    if (!submitWrite(name, value)) {
      lastWrite = { key: 'full.full-rest-a.airframe.lastWrite.rejected' };
      return;
    }
    lastWrite = { key: 'full.full-rest-a.airframe.lastWrite.submitted', params: { name, value } };
  }

  function writeHint(name: string): string {
    const w = writeStateOf(name);
    if (w === undefined) return '';
    if (w.phase === 'sending') return t('full.full-rest-a.airframe.write.sending');
    if (w.phase === 'done') return t('full.full-rest-a.airframe.write.done');
    if (w.phase === 'failed') return t('full.full-rest-a.airframe.write.failed', { error: w.error });
    return '';
  }

  function refresh(): void {
    frameClass = getParamValue('FRAME_CLASS');
    frameType = getParamValue('FRAME_TYPE');
    autoStart = getParamValue(PX4_AIRFRAME.autoStart);
  }

  onMount(() => {
    const release = acquireParams();
    const timer = window.setInterval(refresh, REFRESH_MS);
    refresh();
    return () => {
      window.clearInterval(timer);
      release();
    };
  });
</script>

<div class="af">
  <div class="hdr">
    <b>{t('full.full-rest-a.airframe.title')}</b>
    <span class="dim">
      {px4 ? t('full.full-rest-a.airframe.subtitle.px4') : t('full.full-rest-a.airframe.subtitle.apm')}
    </span>
  </div>

  <div class="warn">
    <strong>{t('full.full-rest-a.airframe.warn.strong')}</strong>
    {t('full.full-rest-a.airframe.warn.after')}
  </div>

  {#if paramsState.stage === 'idle' && frameClass === null && autoStart === null}
    <div class="empty">{t('full.full-rest-a.airframe.notConnected')}</div>
  {:else}
    <div class="body">
      <div class="pick">
        {#if px4}
          <label class="frow">
            <span>{t('full.full-rest-a.airframe.field.autoStart')}</span>
            <select
              class="sel"
              value={autoStart ?? 0}
              onchange={(e) => setParam(PX4_AIRFRAME.autoStart, Number(e.currentTarget.value))}
            >
              {#if !PX4_AIRFRAMES.some((f) => f.id === (autoStart ?? 0))}
                <option value={autoStart ?? 0}>
                  {t('full.full-rest-a.airframe.option.notInTable', { id: autoStart ?? 0 })}
                </option>
              {/if}
              {#each PX4_AIRFRAMES as f (f.id)}
                <option value={f.id}>{f.id} · {f.name}</option>
              {/each}
            </select>
            <span class="wh">{writeHint(PX4_AIRFRAME.autoStart)}</span>
          </label>
          <div class="dim small">
            {t('full.full-rest-a.airframe.info.frames1')}<code>
              {t('full.full-rest-a.airframe.info.pathExample')}
            </code>{t('full.full-rest-a.airframe.info.frames2', { n: PX4_AIRFRAMES.length })}<code>
              SYS_AUTOSTART
            </code>{t('full.full-rest-a.airframe.info.frames3')}
          </div>
          <label class="frow">
            <span>{t('full.full-rest-a.airframe.field.autoConfig')}</span>
            {#if (getParamMeta(PX4_AIRFRAME.autoConfig)?.values ?? []).length > 0}
              <select
                class="sel"
                value={getParamValue(PX4_AIRFRAME.autoConfig) ?? 0}
                onchange={(e) => setParam(PX4_AIRFRAME.autoConfig, Number(e.currentTarget.value))}
              >
                {#each getParamMeta(PX4_AIRFRAME.autoConfig)!.values! as o (o.value)}
                  <option value={o.value}>{enumText(o)}</option>
                {/each}
              </select>
            {:else}
              <input
                class="num"
                type="number"
                step="1"
                value={getParamValue(PX4_AIRFRAME.autoConfig) ?? 0}
                onchange={(e) => setParam(PX4_AIRFRAME.autoConfig, Number(e.currentTarget.value))}
              />
            {/if}
            <span class="wh">{writeHint(PX4_AIRFRAME.autoConfig)}</span>
          </label>
        {:else}
          <label class="frow">
            <span>{t('full.full-rest-a.airframe.field.frameClass')}</span>
            {#if (getParamMeta('FRAME_CLASS')?.values ?? []).length > 0}
              <select
                class="sel"
                value={frameClass ?? 0}
                onchange={(e) => setParam('FRAME_CLASS', Number(e.currentTarget.value))}
              >
                {#each getParamMeta('FRAME_CLASS')!.values! as o (o.value)}
                  <option value={o.value}>{enumText(o)}</option>
                {/each}
              </select>
            {:else}
              <input
                class="num"
                type="number"
                step="1"
                value={frameClass ?? 0}
                onchange={(e) => setParam('FRAME_CLASS', Number(e.currentTarget.value))}
              />
            {/if}
            <span class="wh">{writeHint('FRAME_CLASS')}</span>
          </label>
          <label class="frow">
            <span>{t('full.full-rest-a.airframe.layout')}</span>
            {#if (getParamMeta('FRAME_TYPE')?.values ?? []).length > 0}
              <select
                class="sel"
                value={frameType ?? 0}
                onchange={(e) => setParam('FRAME_TYPE', Number(e.currentTarget.value))}
              >
                {#each getParamMeta('FRAME_TYPE')!.values! as o (o.value)}
                  <option value={o.value}>{enumText(o)}</option>
                {/each}
              </select>
            {:else}
              <input
                class="num"
                type="number"
                step="1"
                value={frameType ?? 0}
                onchange={(e) => setParam('FRAME_TYPE', Number(e.currentTarget.value))}
              />
            {/if}
            <span class="wh">{writeHint('FRAME_TYPE')}</span>
          </label>
          <div class="dim small">
            {t('full.full-rest-a.airframe.info.apm')}
          </div>
        {/if}

        <label class="confirm">
          <input type="checkbox" bind:checked={armed} />
          {t('full.full-rest-a.airframe.confirm')}
        </label>
      </div>

      <!-- 机架图片方案已取消：只保留下拉选择（需求：不加图，改为下拉列表） -->
    </div>
  {/if}

  {#if lastWrite !== null}<div class="note">{uiText(lastWrite)}</div>{/if}
</div>

<style>
  .af {
    height: 100%;
    overflow: auto;
    padding: 8px;
    font-size: 12px;
    display: flex;
    flex-direction: column;
    gap: 8px;
  }
  .hdr {
    display: flex;
    align-items: baseline;
    gap: 8px;
  }
  .dim {
    color: #5d7486;
    font-size: 11px;
  }
  .dim.small {
    font-size: 11px;
    line-height: 1.65;
  }
  .warn {
    font-size: 11px;
    color: #d9a441;
    background: #2a2113;
    border: 1px solid #4a3a1d;
    border-radius: 4px;
    padding: 6px 8px;
    line-height: 1.65;
  }
  .warn strong {
    color: #ffd479;
  }
  .body {
    display: flex;
    gap: 12px;
    align-items: flex-start;
  }
  .pick {
    flex: 1;
    display: flex;
    flex-direction: column;
    gap: 8px;
    min-width: 0;
  }
  .frow {
    display: flex;
    align-items: center;
    gap: 8px;
  }
  .frow > span:first-child {
    width: 64px;
    flex: none;
    color: #8aa4bb;
    font-size: 11px;
  }
  .sel,
  .num {
    background: #12202c;
    color: #cfe3f5;
    border: 1px solid #24303d;
    border-radius: 3px;
    padding: 3px 6px;
    font-size: 12px;
    min-width: 140px;
  }
  .wh {
    font-size: 11px;
    color: #8aa4bb;
  }
  .confirm {
    display: flex;
    align-items: center;
    gap: 6px;
    font-size: 11px;
    color: #ffb020;
  }
  /* 缺图占位：明确说「没有图」，不拿自绘的近似图充数 */
  .empty {
    color: #8aa4bb;
    font-size: 11px;
  }
  .note {
    font-size: 11px;
    color: #8aa4bb;
    font-family: ui-monospace, monospace;
  }
</style>
