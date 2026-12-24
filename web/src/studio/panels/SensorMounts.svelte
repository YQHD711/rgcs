<script lang="ts">
  import { mountAxes, mountPoint, toDegrees, type Axis, type Mount, type MountField } from '../sensorMounts';
  import { shortestF32 } from '../paramsFeed';
  import type { ParamMetaItem } from '../../lib/decode';
  import { enumText, t, type MessageKey } from '../../lib/i18n/lang.svelte';

  /** 行内错误：词典 key（新）或原始字符串（旧调用/后端） */
  type MountMsg = string | { key: MessageKey; params?: Record<string, string | number> } | { raw: string };
  function invalidText(v: MountMsg | undefined): string {
    if (!v) return '';
    if (typeof v === 'string') return v;
    if ('raw' in v) return v.raw;
    return t(v.key, v.params);
  }

  let {
    mounts,
    values,
    metas,
    draft,
    invalid,
    staged,
    edit,
    undo
  }: {
    mounts: Mount[];
    values: Record<string, number | null>;
    metas: Record<string, ParamMetaItem | null>;
    draft: Record<string, string>;
    invalid: Record<string, MountMsg | undefined>;
    staged: Record<string, { before: number; value: number }>;
    edit: (it: MountField, text: string) => void;
    undo: (name: string) => void;
  } = $props();

  /** 传感器的标题/字段名来自 sensorMounts.ts 的中文数据，这里按模式映射到词典；
   *  已本地化（英文）的文案匹配不上时原样返回，不破坏显示。 */
  const MOUNT_TITLE_KEYS: Record<string, MessageKey> = {
    飞控板: 'full.full-rest-b.mount.title.flightController',
    外部视觉: 'full.full-rest-b.mount.title.externalVision',
    光流: 'full.full-rest-b.mount.title.opticalFlow',
    测距仪: 'full.full-rest-b.mount.title.rangefinder',
    降落目标: 'full.full-rest-b.mount.title.landingTarget',
    自定义旋转开关: 'full.full-rest-b.mount.title.customRotationSwitch',
    视觉定位: 'full.full-rest-b.mount.title.visualPositioning',
    精准降落: 'full.full-rest-b.mount.title.precisionLanding',
    定位信标: 'full.full-rest-b.mount.title.beacon'
  };

  function mountTitle(title: string): string {
    const key = MOUNT_TITLE_KEYS[title];
    if (key) return t(key);
    let m = title.match(/^(加速度计|陀螺仪|罗盘) (\d+)$/);
    if (m) {
      const which: MessageKey =
        m[1] === '加速度计'
          ? 'full.full-rest-b.mount.title.accelerometer'
          : m[1] === '陀螺仪'
            ? 'full.full-rest-b.mount.title.gyroscope'
            : 'full.full-rest-b.mount.title.compass';
      return t(which, { n: m[2]! });
    }
    m = title.match(/^GPS (\d+)$/);
    if (m) return t('full.full-rest-b.mount.title.gps', { n: m[1]! });
    m = title.match(/^IMU (\d+)$/);
    if (m) return t('full.full-rest-b.mount.title.imu', { n: m[1]! });
    m = title.match(/^双天线航向 · (.+)$/);
    if (m) return t('full.full-rest-b.mount.title.dualHeading', { name: m[1]! });
    m = title.match(/^自定义旋转 · (.+)$/);
    if (m) return t('full.full-rest-b.mount.title.customRotation', { name: m[1]! });
    m = title.match(/^天线基线 (\d+)$/);
    if (m) return t('full.full-rest-b.mount.title.antennaBaseline', { n: m[1]! });
    m = title.match(/^测距仪 (.+)$/);
    if (m) return t('full.full-rest-b.mount.title.rangefinderN', { name: m[1]! });
    m = title.match(/^避障 (.+)$/);
    if (m) return t('full.full-rest-b.mount.title.proximity', { name: m[1]! });
    m = title.match(/^轮速计 (.+)$/);
    if (m) return t('full.full-rest-b.mount.title.wheelEncoder', { name: m[1]! });
    return title;
  }

  const FIELD_LABEL_KEYS: Record<string, MessageKey> = {
    'X · 前': 'full.full-rest-b.mount.axis.forward',
    'Y · 右': 'full.full-rest-b.mount.axis.right',
    'Z · 下': 'full.full-rest-b.mount.axis.down',
    横滚: 'full.full-rest-b.mount.axis.roll',
    俯仰: 'full.full-rest-b.mount.axis.pitch',
    偏航: 'full.full-rest-b.mount.axis.yaw',
    安装朝向: 'full.full-rest-b.mount.axis.rotation',
    启用自定义旋转: 'full.full-rest-b.mount.field.enableCustomRotation'
  };

  function fieldLabel(label: string): string {
    const key = FIELD_LABEL_KEYS[label];
    return key ? t(key) : label;
  }

  function enumValueText(o: { text: string; text_en?: string }): string {
    if (o.text === '关闭') return t('full.full-rest-b.mount.valueOff');
    if (o.text === '启用') return t('full.full-rest-b.mount.valueOn');
    return enumText(o);
  }

  /** 用参数名/参数前缀判断特殊组，不按（可能被翻译的）显示标题判断 */
  function isAntennaBaseline(m: Mount): boolean {
    return m.items.some((f) => /^GPS\d*_MB\d*_OFS_/.test(f.param));
  }
  function isCustomSwitch(m: Mount): boolean {
    return m.items.some((f) => f.param === 'CUST_ROT_ENABLE');
  }
  /** 选中项的稳定标识：该组第一个参数名（不随显示语言变化） */
  function mountKey(m: Mount): string {
    return m.items[0]?.param ?? m.title;
  }

  let selected = $state('');
  const sensor = $derived(mounts.find((m) => mountKey(m) === selected) ?? mounts[0]);
  const fields = $derived(sensor?.items ?? []);
  const axis = (key: Axis) => fields.find((f) => f.axis === key);
  function number(key: Axis) {
    const f = axis(key);
    if (!f) return 0;
    const value = Number(draft[f.param] ?? staged[f.param]?.value ?? values[f.param]);
    return Number.isFinite(value) ? value : 0;
  }
  const orientation = $derived(axis('rotation'));
  const option = $derived(
    orientation ? metas[orientation.param]?.values?.find((o) => o.value === number('rotation')) : undefined
  );
  const orientationText = $derived(option ? enumValueText(option) : String(number('rotation')));
  const internal = $derived(!!orientation?.param.startsWith('CAL_') && values[orientation.param] === -1);
  const customMag = $derived(orientation?.param.startsWith('CAL_MAG') && number('rotation') !== 100);
  const angles = $derived.by(() => {
    const text = option?.text_en ?? option?.text ?? '';
    const delta = (key: Axis) => (customMag ? 0 : toDegrees(number(key), axis(key)?.unit));
    const directions: Record<string, number> = {
      forward: 0,
      'forward-right': 45,
      right: 90,
      'back-right': 135,
      back: 180,
      'back-left': 225,
      left: 270,
      'forward-left': 315
    };
    const direction = directions[text.toLowerCase()];
    const match = (key: string) => Number(text.match(new RegExp(key + '\\s*(-?[0-9.]+)', 'i'))?.[1] ?? 0);
    const yaw = (direction ?? match('Yaw')) + delta('yaw');
    const pitch = (/^down/i.test(text) ? -90 : /^up$/i.test(text) ? 90 : match('Pitch')) + delta('pitch');
    const roll = (/upside down/i.test(text) ? 180 : match('Roll')) + delta('roll');
    const known =
      !orientation ||
      direction != null ||
      /yaw|pitch|roll|none|no rotation|default|^down|^up$|upside down/i.test(text) ||
      (orientation.param.startsWith('CAL_MAG') && number('rotation') === 100);
    return { roll, pitch, yaw, known };
  });
  const vectors = $derived(
    !internal && angles.known && fields.some((f) => !'XYZ'.includes(f.axis))
      ? mountAxes(angles.roll, angles.pitch, angles.yaw)
      : []
  );
  const position = $derived(fields.some((f) => 'XYZ'.includes(f.axis)));
  let scale = $state(0.5);
  let dragging = $state<number | null>(null);
  const needed = $derived(Math.max(Math.abs(number('X')), Math.abs(number('Y')), Math.abs(number('Z'))));
  let dragRadius = 0;
  const radius = $derived(dragging !== null ? dragRadius : needed > scale ? Math.ceil(needed * 2) / 2 : scale);
  function drag(e: PointerEvent & { currentTarget: SVGSVGElement }, top: boolean) {
    if (dragging !== e.pointerId) return;
    const matrix = e.currentTarget.getScreenCTM();
    if (!matrix) return;
    const p = new DOMPoint(e.clientX, e.clientY).matrixTransform(matrix.inverse());
    const coords = mountPoint(top, p.x - 132, p.y - 96, radius);
    for (const [key, x] of Object.entries(coords)) {
      const field = axis(key as Axis);
      if (field && field.unit === 'm') edit(field, String(x));
    }
  }
</script>

{#if sensor}
  <div class="select-row">
    <select
      aria-label={t('full.full-rest-b.mount.deviceAria')}
      value={mountKey(sensor)}
      onchange={(e) => {
        selected = e.currentTarget.value;
        dragging = null;
      }}
    >
      {#each mounts as m (mountKey(m))}
        <option value={mountKey(m)}>{mountTitle(m.title)}{m.items.some((f) => staged[f.param]) ? ' •' : ''}</option>
      {/each}
    </select>
    <span>{t('full.full-rest-b.mount.groupCount', { count: mounts.length })}</span>
    {#if position}
      <select
        aria-label={t('full.full-rest-b.mount.viewRadiusAria')}
        value={String(scale)}
        onchange={(e) => (scale = Number(e.currentTarget.value))}
      >
        {#each [0.1, 0.5, 1, 2, 5, 10] as n (n)}<option value={String(n)}>± {n} m</option>{/each}
      </select>
    {/if}
  </div>
  <div class="mount-layout">
    <div>
      <div class="views">
        {#each [true, false] as top (top)}
          {@const dx = (76 * number(top ? 'Y' : 'X')) / radius}
          {@const dy = (76 * (top ? -number('X') : number('Z'))) / radius}
          {@const movable = fields.some((f) => f.unit === 'm' && (top ? ['X', 'Y'] : ['X', 'Z']).includes(f.axis))}
          <svg
            viewBox="0 0 264 192"
            role="img"
            aria-label={top ? t('full.full-rest-b.mount.topAria') : t('full.full-rest-b.mount.sideAria')}
            class:movable
            onpointerdown={(e) => {
              if (!movable || e.button !== 0 || dragging !== null) return;
              e.currentTarget.setPointerCapture(e.pointerId);
              dragRadius = radius;
              dragging = e.pointerId;
              drag(e, top);
            }}
            onpointermove={(e) => drag(e, top)}
            onlostpointercapture={() => (dragging = null)}
          >
            <text x="10" y="17">{top ? t('full.full-rest-b.mount.top') : t('full.full-rest-b.mount.side')}</text>
            <g transform="translate(132 96)">
              {#each [-76, -57, -38, -19, 0, 19, 38, 57, 76] as v (v)}
                <path d={'M-76 ' + v + 'h152 M' + v + ' -76v152'} stroke={v === 0 ? '#466175' : '#1c3446'} />
              {/each}
              <g stroke="#53768c" fill="#163143" stroke-width="1.5">
                {#if top}
                  <path d="M-40 -40 L40 40 M40 -40 L-40 40" stroke-width="6" />
                  {#each [-40, 40] as x (x)}{#each [-40, 40] as y (y)}<circle
                        cx={x}
                        cy={y}
                        r="17"
                        fill-opacity=".52"
                      />{/each}{/each}
                  <path d="M0 -37 L17 -20 V21 L9 32 H-9 L-17 21 V-20 Z" />
                  <path d="M-9 -24 L0 -34 L9 -24" stroke="#ffbf52" fill="none" stroke-width="3" />
                {:else}
                  <path d="M-48 0 H48 M-43 0V-12 M43 0V-12 M-61 -12H-25 M25 -12H61" stroke-width="4" />
                  <path d="M-30 -9 H22 L35 0 L22 10 H-30Z" />
                  <path d="M24 -7 L33 0 L24 7" stroke="#ffbf52" fill="none" stroke-width="3" />
                {/if}
              </g>
              <text x={top ? -15 : 80} y={top ? -81 : 4} fill="#ffcc78">
                {t('full.full-rest-b.mount.axisXForward')}
              </text>
              <text x={top ? 80 : -14} y={top ? 4 : 89}>
                {top ? t('full.full-rest-b.mount.axisYRight') : t('full.full-rest-b.mount.axisZDown')}
              </text>
              <circle r="3" fill="#fff" />
              <path d={'M0 0H' + dx + 'V' + dy} stroke="#55e8b3" stroke-dasharray="3 2" fill="none" />
              <g transform={'translate(' + dx + ' ' + dy + ')'}>
                <circle r="10" fill="#0b443d" stroke="#58efbf" stroke-width="1.5" />
                <circle r="4" fill="#68ffd1" />
                {#each vectors as vector (vector.color)}
                  {@const x = top ? vector.y : vector.x}
                  {@const y = top ? -vector.x : vector.z}
                  {@const length = Math.hypot(x, y) * 32}
                  {#if length > 2}
                    <path
                      transform={'rotate(' + (Math.atan2(x, -y) * 180) / Math.PI + ')'}
                      d={'M0 0V-' + length + 'm-4 5l4 -5l4 5'}
                      stroke={vector.color}
                      stroke-width="2.3"
                      fill="none"
                    />
                  {/if}
                {/each}
              </g>
            </g>
          </svg>
        {/each}
      </div>
      <p>
        {position
          ? t('full.full-rest-b.mount.dragHint', { step: radius / 4 })
          : t('full.full-rest-b.mount.directionOnly')}
      </p>
      {#if position && !['X', 'Y', 'Z'].every((k) => axis(k as Axis))}
        <p>{t('full.full-rest-b.mount.missingAxes')}</p>
      {/if}
      {#if isAntennaBaseline(sensor)}<p>{t('full.full-rest-b.mount.baselineNote')}</p>{/if}
      {#if isCustomSwitch(sensor)}<p>{t('full.full-rest-b.mount.customSwitchNote')}</p>
      {:else if orientation}<p>{t('full.full-rest-b.mount.orientation', { value: orientationText })}</p>{/if}
      {#if vectors.length}
        <p>
          <span style="color:#61f0bd">{t('full.full-rest-b.mount.legendForward')}</span> ·
          <span style="color:#60baff">{t('full.full-rest-b.mount.legendRight')}</span>
        </p>
        <p>
          {t('full.full-rest-b.mount.angleReference', {
            roll: angles.roll.toFixed(1),
            pitch: angles.pitch.toFixed(1),
            yaw: angles.yaw.toFixed(1)
          })}
        </p>
      {/if}
    </div>
    <div class="controls">
      {#if internal}<p>{t('full.full-rest-b.mount.internal')}</p>
      {:else if customMag}<p>{t('full.full-rest-b.mount.customMag')}</p>{/if}
      {#each fields as f (f.param)}
        {@const name = f.param}
        {@const before = values[name]}
        {@const range = metas[name]?.range}
        {@const options = f.values ?? metas[name]?.values ?? []}
        <div class="field" class:changed={!!staged[name]} title={metas[name]?.documentation}>
          <div><b>{fieldLabel(f.label ?? '')}</b> {f.unit ?? ''}<code>{name}</code></div>
          <div>
            {#if f.axis === 'rotation'}
              <select
                aria-label={name}
                disabled={internal || !options.length || before == null}
                value={String(staged[name]?.value ?? before)}
                onchange={(e) => edit(f, e.currentTarget.value)}
              >
                {#if !options.some((o) => o.value === before)}<option value={String(before)}>
                    {t('full.full-rest-b.mount.enumMissing', { value: before ?? '—' })}
                  </option>{/if}
                {#each options as o (o.value)}
                  <option value={String(o.value)} disabled={name.startsWith('CAL_') && o.value === -1}>
                    {o.value} · {enumValueText(o)}
                  </option>
                {/each}
              </select>
            {:else}
              <input
                aria-label={name}
                type="text"
                inputmode="decimal"
                disabled={internal || customMag || before == null}
                value={draft[name] ?? (before == null ? '' : shortestF32(before))}
                oninput={(e) => edit(f, e.currentTarget.value)}
              />
            {/if}
            {#if range}<small>{range[0]} … {range[1]}</small>{/if}
          </div>
          {#if f.axis === 'rotation' && !options.length}<small>
              {t('full.full-rest-b.mount.enumNotProvided')}
            </small>{/if}
          {#if staged[name] || invalid[name]}
            <div class="diff">
              {invalidText(invalid[name]) ||
                t('full.full-rest-b.mount.originalValue', { value: shortestF32(staged[name]!.before) })}
              <button onclick={() => undo(name)}>{t('full.full-rest-b.mount.undo')}</button>
            </div>
          {/if}
        </div>
      {/each}
    </div>
  </div>
{:else}
  <p>{t('full.full-rest-b.mount.waiting')}</p>
{/if}

<style>
  .select-row,
  .diff {
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    gap: 8px;
  }
  .select-row {
    margin: 6px 0 10px;
    color: #98b3c8;
  }
  .select-row span {
    flex: 1;
  }
  .mount-layout {
    display: grid;
    grid-template-columns: minmax(0, 1.5fr) minmax(280px, 1fr);
    gap: 14px;
    font-size: 12px;
    color: #b8cfe0;
  }
  .views {
    display: grid;
    grid-template-columns: repeat(2, minmax(0, 1fr));
    gap: 6px;
  }
  svg {
    display: block;
    width: 100%;
    background: #09141f;
    border: 1px solid #264153;
    border-radius: 7px;
    color: #b2cfe1;
    fill: currentColor;
    font-size: 10px;
    user-select: none;
  }
  svg.movable {
    cursor: crosshair;
    touch-action: none;
  }
  .field {
    display: grid;
    grid-template-columns: minmax(113px, 1fr) minmax(0, 1.2fr);
    gap: 6px;
    align-items: center;
    border-bottom: 1px solid #243642;
    padding: 7px 4px;
  }
  .changed {
    background: #10332b;
  }
  input,
  select,
  button {
    background: #101f2a;
    border: 1px solid #385366;
    color: #cee7f7;
    border-radius: 5px;
    padding: 5px;
  }
  input,
  .field :global(.fsel-btn) {
    width: 100%;
    min-width: 0;
    max-width: 100%;
    box-sizing: border-box;
  }
  code,
  small {
    display: block;
    color: #8eb1cd;
    margin-top: 3px;
  }
  .diff {
    color: #ffd080;
    grid-column: 1/-1;
    justify-content: space-between;
  }
  @media (max-height: 520px) {
    .select-row {
      margin: 2px 0 4px;
    }
    .field {
      padding: 3px;
      gap: 3px;
      grid-template-columns: 112px minmax(0, 1fr) 64px;
    }
    .field .diff {
      grid-column: auto;
      flex-direction: column;
      gap: 1px;
      font-size: 10px;
    }
    .field:not(.changed) > div:nth-child(2) {
      grid-column: 2/-1;
    }
    .field input,
    .field button {
      padding: 3px;
    }
    .field small {
      font-size: 10px;
      margin: 0;
    }
    .views svg {
      max-height: 138px;
    }
    p {
      margin: 4px 0;
    }
  }
  @container (max-width:620px) {
    .mount-layout {
      grid-template-columns: minmax(0, 1fr);
    }
  }
</style>
