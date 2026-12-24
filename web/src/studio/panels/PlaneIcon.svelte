<script lang="ts">
  /**
   * 六面校准的姿态示意图：把机体当成**三维长方体**转过去画，不再是"俯视图转 90°"。
   *
   * ## 为什么改
   *
   * 用户看了上一版直接说「图标提示容易让人误解」。原因很实在：2D 俯视轮廓没有
   * 第三个维度，于是
   *   · 「水平」和「机尾朝下」画出来一模一样（都是机头朝上）；
   *   · 「左侧朝下」转完只是"机头朝右"，读不出哪一侧贴地；
   *   · 「倒扣」只能靠镜像表达，而对称的四轴镜像看不出来。
   *
   * 校准只问一件事：**现在哪个面朝地**。所以画三维：金色前脸 = 机头，尾撑 + 垂尾 = 机尾，
   * 机顶亮绿带圆环、机腹暗绿带圆点。按飞控要的姿态转好，再等距投影，
   * 哪个面贴着底面线一眼可见，六个面互不相同。
   *
   * 几何与投影在 `src/lib/poseIcon.ts`（纯函数，有单测）。
   * 姿态角度直接取自 `calibProtocol.SIDE_TARGET` —— **不在这个文件里另写一份**，
   * 否则哪天协议表改了，图标会和"还差多少度"的提示互相矛盾。
   *
   * ## 上一版踩过的两个坑（别再踩回去）
   *
   * 1. `<g style="transform: rotate(90deg); transform-origin: 50% 50%">` 在 SVG 里
   *    的百分比原点按**视口**解析，不是按图形包围盒 —— 旋转中心跑到画布外，
   *    五个图标全被甩出 viewBox，界面上只剩"水平"那一格有图。
   * 2. 2D 旋转/镜像表达不了六个面，「左侧朝下」还画成了一只左翼朝上的镜像图。
   */
  interface Props {
    /** 1..6，与 `ACCELCAL_VEHICLE_POS` 一致；0 = 画水平姿态 */
    pos: number;
    /** 边长（px） */
    size?: number;
    /** 是否高亮（当前该摆的那一面） */
    active?: boolean;
    live?: { roll: number; pitch: number };
  }
  let { pos, size = 56, active = false, live }: Props = $props();

  import { ACCELCAL_POS, SIDE_TARGET, type CalSide } from '../../lib/calibProtocol';
  import { poseGeometry } from '../../lib/poseIcon';
  import { t } from '../../lib/i18n/lang.svelte';

  /** pos → 目标姿态。由协议表反查生成，不手抄角度 */
  const TARGET_OF_POS: Record<number, { roll: number; pitch: number }> = {};
  for (const [side, p] of Object.entries(ACCELCAL_POS) as [CalSide, number][]) {
    TARGET_OF_POS[p] = SIDE_TARGET[side];
  }

  const target = $derived(live ?? TARGET_OF_POS[pos] ?? { roll: 0, pitch: 0 });
  // 当前该摆的那一面：机头面换成高亮橙，其余保持本来的颜色
  const geo = $derived(poseGeometry(target.roll, target.pitch, active || live ? '#ffb020' : '#e3ad43'));
</script>

<svg
  width={size}
  height={size}
  viewBox="-50 -50 100 100"
  class="plane"
  class:active
  role="img"
  aria-label={live ? t('full.full-rest-b.planeIcon.liveAria') : t('full.full-rest-b.planeIcon.poseAria', { pos })}
>
  <!-- 由远及近，poseGeometry 已经排好序 -->
  {#each geo.items as it, i (i)}
    {#if it.kind === 'poly'}
      <polygon points={it.points} fill={it.fill} stroke={it.stroke} stroke-width={it.width} stroke-linejoin="round" />
    {:else if it.kind === 'line'}
      <line
        x1={it.x1}
        y1={it.y1}
        x2={it.x2}
        y2={it.y2}
        stroke={it.stroke}
        stroke-width={it.width}
        stroke-linecap="round"
      />
    {:else}
      <circle cx={it.cx} cy={it.cy} r={it.r} fill={it.fill} stroke={it.stroke ?? 'none'} stroke-width={it.width ?? 0} />
    {/if}
  {/each}
  <!-- 底面线：所有姿态都以它为准，"哪一面贴地"才有参照 -->
  <line x1="-47" y1={geo.groundY} x2="47" y2={geo.groundY} stroke="#24303d" stroke-width="2" stroke-dasharray="4 3" />
</svg>

<style>
  .plane {
    display: block;
  }
  .plane.active {
    filter: drop-shadow(0 0 5px #ffb02066);
  }
</style>
