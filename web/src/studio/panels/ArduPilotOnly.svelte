<script lang="ts">
  /**
   * 「这个面板是 ArduPilot 专用」的提示。
   *
   * ## 写作原则：只说当前固件下用户要做的事
   *
   * 第一版写了三大段：ArduPilot 的参数名长什么样、PX4 的对应参数为什么不能映射、
   * 两边语义差在哪。**那是给开发者看的，不该出现在界面上**——
   * 用户在 PX4 上只想知道两件事：
   *   1. 这个面板为什么不能用了
   *   2. 我要做这件事该去哪
   *
   * 现在的文案只有这两条。对比论证一律放代码注释里。
   */
  import { autopilotName, readAutopilot } from '../../lib/vehicleMode';
  import { t } from '../../lib/i18n/lang.svelte';

  interface Props {
    /** 一句话说清这个面板要的是什么（不展开 ArduPilot 的细节） */
    what: string;
    /** PX4 上该去哪做这件事 */
    alt: string;
  }
  let { what, alt }: Props = $props();

  const ap = $derived(readAutopilot());
</script>

<div class="aponly">
  <div class="h">{t('full.full-rest-b.ardupilotOnly.title')}</div>
  <div class="body">
    <p>
      {t('full.full-rest-b.ardupilotOnly.currentPrefix')}<b>{autopilotName(ap)}</b>{t(
        'full.full-rest-b.ardupilotOnly.currentSuffix',
        { what, name: autopilotName(ap) }
      )}
    </p>
    <p class="alt">{alt}</p>
  </div>
</div>

<style>
  .aponly {
    padding: 10px 12px;
    font-size: 12px;
    line-height: 1.7;
    color: #9fb4c7;
    display: flex;
    flex-direction: column;
    gap: 8px;
    font-family: ui-sans-serif, system-ui, 'PingFang SC', 'Microsoft YaHei', sans-serif;
  }
  .h {
    color: #d9a441;
  }
  .body {
    background: #2a2113;
    border: 1px solid #4a3a1d;
    border-radius: 4px;
    padding: 8px 10px;
  }
  .body p {
    margin: 0;
  }
  .body b {
    color: #ffd479;
  }
  /* 第二条（去哪做）用绿色，与「为什么不能用」在视觉上分开 */
  .alt {
    color: #8ee9b0;
    margin-top: 4px !important;
  }
</style>
