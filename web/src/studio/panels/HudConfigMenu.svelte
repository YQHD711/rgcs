<script lang="ts">
  /**
   * HUD 显示配置浮层。
   *
   * 只在**编辑布局**时出现（跟拆分/关闭按钮一起）。理由是：
   * 飞行时不该有东西能在画布上方弹出来抢注意力。
   *
   * 配置写进 `node.config`（走 updateConfig），与预设一起被持久化——
   * 所以"我的 HUD 布局"是可以导出/分享的。
   */
  import { FIELDS } from '../../lib/fields';
  import { fieldLabel } from '../../lib/i18n/fieldLabels';
  import { currentLang, t, type MessageKey } from '../../lib/i18n/lang.svelte';
  import { HUD_CONFIG_DEFAULT, type HudConfig } from '../../render/hud';
  import { fieldUnit, newAlarm, readAlarms, type Alarm } from '../alarms';

  const OP_LABEL_KEYS: Record<Alarm['op'], MessageKey> = {
    lt: 'full.full-rest-b.hudCfg.opLt',
    gt: 'full.full-rest-b.hudCfg.opGt',
    abs_gt: 'full.full-rest-b.hudCfg.opAbsGt'
  };

  interface Props {
    config: Record<string, unknown>;
    update: (patch: Record<string, unknown>) => void;
    close: () => void;
  }
  let { config, update, close }: Props = $props();

  /** 把 node.config 里的值读成 HudConfig（缺的用默认） */
  const cur = $derived.by((): HudConfig => {
    const out = { ...HUD_CONFIG_DEFAULT };
    for (const k of Object.keys(HUD_CONFIG_DEFAULT) as (keyof HudConfig)[]) {
      if (k === 'customFields') {
        const v = config[k];
        if (Array.isArray(v)) out.customFields = v.filter((x) => typeof x === 'number').slice(0, 4);
      } else if (typeof config[k] === 'boolean') {
        (out as unknown as Record<string, boolean>)[k] = config[k] as boolean;
      }
    }
    return out;
  });

  /** 分组：把 10 个开关按"画面区域"排，而不是按字母序 */
  const BOOLS: { key: keyof HudConfig; labelKey: MessageKey; hintKey: MessageKey }[][] = [
    [
      {
        key: 'headingTape',
        labelKey: 'full.full-rest-b.hudCfg.headingTape',
        hintKey: 'full.full-rest-b.hudCfg.headingTapeHint'
      },
      {
        key: 'speedTape',
        labelKey: 'full.full-rest-b.hudCfg.speedTape',
        hintKey: 'full.full-rest-b.hudCfg.speedTapeHint'
      },
      { key: 'altTape', labelKey: 'full.full-rest-b.hudCfg.altTape', hintKey: 'full.full-rest-b.hudCfg.altTapeHint' },
      {
        key: 'centerBadge',
        labelKey: 'full.full-rest-b.hudCfg.centerBadge',
        hintKey: 'full.full-rest-b.hudCfg.centerBadgeHint'
      }
    ],
    [
      {
        key: 'statusBattery',
        labelKey: 'full.full-rest-b.hudCfg.statusBattery',
        hintKey: 'full.full-rest-b.hudCfg.statusBatteryHint'
      },
      {
        key: 'statusGps',
        labelKey: 'full.full-rest-b.hudCfg.statusGps',
        hintKey: 'full.full-rest-b.hudCfg.statusGpsHint'
      },
      {
        key: 'statusEkf',
        labelKey: 'full.full-rest-b.hudCfg.statusEkf',
        hintKey: 'full.full-rest-b.hudCfg.statusEkfHint'
      },
      {
        key: 'statusVibe',
        labelKey: 'full.full-rest-b.hudCfg.statusVibe',
        hintKey: 'full.full-rest-b.hudCfg.statusVibeHint'
      },
      {
        key: 'statusLink',
        labelKey: 'full.full-rest-b.hudCfg.statusLink',
        hintKey: 'full.full-rest-b.hudCfg.statusLinkHint'
      }
    ]
  ];

  function toggle(key: keyof HudConfig, on: boolean): void {
    update({ [key]: on });
  }

  function toggleField(id: number): void {
    const list = cur.customFields;
    const next = list.includes(id) ? list.filter((x) => x !== id) : [...list, id].slice(0, 4);
    update({ customFields: next });
  }

  // ---- 自定义警告 ----
  const alarms = $derived(readAlarms(config));

  function writeAlarms(next: Alarm[]): void {
    update({ alarms: next });
  }

  function addAlarm(): void {
    writeAlarms([...alarms, newAlarm(alarms)]);
  }

  function patchAlarm(id: string, patch: Partial<Alarm>): void {
    writeAlarms(alarms.map((a) => (a.id === id ? { ...a, ...patch } : a)));
  }

  function removeAlarm(id: string): void {
    writeAlarms(alarms.filter((a) => a.id !== id));
  }
</script>

<div class="menu" role="dialog" aria-label={t('full.full-rest-b.hudCfg.aria')}>
  <div class="mh">
    <b>{t('full.full-rest-b.hudCfg.title')}</b>
    <span class="dim">{t('full.full-rest-b.hudCfg.subtitle')}</span>
    <span class="grow"></span>
    <button class="x" onclick={close} title={t('full.full-rest-b.hudCfg.close')}>×</button>
  </div>

  {#each BOOLS as group, gi (gi)}
    {#if gi > 0}<div class="sep"></div>{/if}
    <div class="grid">
      {#each group as b (b.key)}
        <label class="row">
          <input
            type="checkbox"
            checked={cur[b.key] === true}
            onchange={(e) => toggle(b.key, e.currentTarget.checked)}
          />
          <span class="lbl">{t(b.labelKey)}</span>
          <span class="hint">{t(b.hintKey)}</span>
        </label>
      {/each}
    </div>
  {/each}

  <div class="sep"></div>
  <div class="fh">
    {t('full.full-rest-b.hudCfg.customFields')} <span class="dim">{t('full.full-rest-b.hudCfg.customFieldsHint')}</span>
    {#if cur.customFields.length > 0}
      <button class="clear" onclick={() => update({ customFields: [] })}>{t('full.full-rest-b.hudCfg.clear')}</button>
    {/if}
  </div>
  <div class="chips">
    {#each FIELDS as f (f.id)}
      <button
        class="chip"
        class:on={cur.customFields.includes(f.id)}
        title={f.name + ' (' + f.unit + ')'}
        onclick={() => toggleField(f.id)}
      >
        {f.id}
        {fieldLabel(f.name, currentLang())}
      </button>
    {/each}
  </div>

  <div class="sep"></div>
  <div class="fh">
    {t('full.full-rest-b.hudCfg.customAlarms')} <span class="dim">{t('full.full-rest-b.hudCfg.customAlarmsHint')}</span>
    <button class="clear" onclick={addAlarm}>{t('full.full-rest-b.hudCfg.addAlarm')}</button>
  </div>
  {#if alarms.length === 0}
    <div class="dim" style:line-height="1.6">
      {t('full.full-rest-b.hudCfg.noAlarms')}
      <br />
      <span class="dim">{t('full.full-rest-b.hudCfg.noAlarmsHint')}</span>
    </div>
  {:else}
    <div class="alarms">
      {#each alarms as a (a.id)}
        <div class="alarm">
          <select
            class="sel"
            value={String(a.fieldId)}
            onchange={(e) => patchAlarm(a.id, { fieldId: Number(e.currentTarget.value) })}
          >
            {#each FIELDS as f (f.id)}
              <option value={String(f.id)}>{f.id} {fieldLabel(f.name, currentLang())}</option>
            {/each}
          </select>
          <select
            class="sel op"
            value={a.op}
            onchange={(e) => patchAlarm(a.id, { op: e.currentTarget.value as Alarm['op'] })}
          >
            {#each Object.entries(OP_LABEL_KEYS) as [k, labelKey] (k)}
              <option value={k}>{t(labelKey)}</option>
            {/each}
          </select>
          <input
            class="num"
            type="text"
            inputmode="decimal"
            value={String(a.value)}
            onchange={(e) => {
              const v = Number(e.currentTarget.value);
              if (Number.isFinite(v)) patchAlarm(a.id, { value: v });
            }}
          />
          <span class="unit">{fieldUnit(a.fieldId)}</span>
          <select
            class="sel lv"
            value={a.level}
            onchange={(e) => patchAlarm(a.id, { level: e.currentTarget.value as Alarm['level'] })}
          >
            <option value="warn">{t('full.full-rest-b.hudCfg.levelWarn')}</option>
            <option value="fail">{t('full.full-rest-b.hudCfg.levelFail')}</option>
          </select>
          <button class="del" title={t('full.full-rest-b.hudCfg.delete')} onclick={() => removeAlarm(a.id)}>×</button>
        </div>
      {/each}
    </div>
  {/if}
</div>

<style>
  .menu {
    position: absolute;
    top: 100%;
    right: 0;
    z-index: 30;
    /* 380 在 390 宽的手机上会顶到两边，溢出被裁掉一截；留 16px 给两边的空白 */
    width: min(380px, calc(100vw - 16px));
    max-height: 70vh;
    overflow-y: auto;
    background: #0b131a;
    border: 1px solid #24303d;
    border-radius: 4px;
    box-shadow: 0 8px 24px rgba(0, 0, 0, 0.5);
    padding: 8px;
    font-size: 11px;
    font-family: ui-sans-serif, system-ui, 'PingFang SC', 'Microsoft YaHei', sans-serif;
  }
  .mh {
    display: flex;
    align-items: baseline;
    gap: 8px;
    margin-bottom: 6px;
  }
  .dim {
    color: #5d7486;
    font-size: 11px;
  }
  .grow {
    flex: 1;
  }
  .x {
    background: none;
    border: none;
    color: #8aa4bb;
    cursor: pointer;
    font-size: 14px;
    line-height: 1;
    padding: 0 2px;
  }
  .x:hover {
    color: #ff6b6b;
  }
  .grid {
    display: flex;
    flex-direction: column;
    gap: 2px;
  }
  .row {
    display: flex;
    align-items: center;
    gap: 6px;
    padding: 2px 0;
    cursor: pointer;
  }
  .lbl {
    color: #c9d7e2;
  }
  .hint {
    color: #5d7486;
    font-size: 11px;
  }
  .sep {
    height: 1px;
    background: #16222d;
    margin: 6px 0;
  }
  .fh {
    display: flex;
    align-items: baseline;
    gap: 6px;
    margin-bottom: 5px;
    color: #c9d7e2;
  }
  .clear {
    margin-left: auto;
    background: none;
    border: 1px solid #24303d;
    color: #8aa4bb;
    border-radius: 3px;
    padding: 1px 6px;
    font-size: 11px;
    cursor: pointer;
  }
  .chips {
    display: flex;
    flex-wrap: wrap;
    gap: 3px;
  }
  .chip {
    background: #0a1218;
    border: 1px solid #24303d;
    color: #8aa4bb;
    border-radius: 3px;
    padding: 1px 5px;
    font-size: 11px;
    cursor: pointer;
    font-family: ui-monospace, monospace;
  }
  .chip.on {
    background: #12301f;
    border-color: #1f6b43;
    color: #8ee9b0;
  }
  .alarms {
    display: flex;
    flex-direction: column;
    gap: 3px;
  }
  .alarm {
    display: flex;
    align-items: center;
    gap: 3px;
  }
  .sel,
  .num {
    background: #0a1218;
    color: #cfe3f5;
    border: 1px solid #24303d;
    border-radius: 3px;
    font-size: 11px;
    padding: 1px 3px;
  }
  .sel {
    max-width: 6.5rem;
  }
  .sel.op {
    max-width: 5.5rem;
  }
  .sel.lv {
    max-width: 4rem;
  }
  .num {
    width: 3.6rem;
    font-family: ui-monospace, monospace;
  }
  .unit {
    font-size: 11px;
    color: #5d7486;
    min-width: 1.8rem;
  }
  .del {
    background: none;
    border: none;
    color: #8aa4bb;
    cursor: pointer;
    font-size: 12px;
    padding: 0 2px;
  }
  .del:hover {
    color: #ff6b6b;
  }
  .chip:hover {
    border-color: #35507a;
  }
</style>
