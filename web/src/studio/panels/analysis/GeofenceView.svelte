<script lang="ts">
  /**
   * GeofenceGenerator 原生视图：多边形/圆坐标输入 → 校验、简化、面积/质心、SVG 预览与 RGCS 围栏导出。
   *
   * 对应 crates/logtools/src/geofence_generator.rs 的结果 schema（schema=1, kind="geofence_generator"）。
   * 无日志也可用（纯坐标）；当前日志为 DataFlash .bin 时可启用「日志 GPS 轨迹凸包」或以日志定位为圆心。
   * 导出三种形式：.waypoints（QGC WPL 110，含洞/排除/圆）、rgcs_polygon（fence.polygon.set JSON）、
   * 伴随 .param（仅 FENCE_ENABLE / FENCE_TYPE）。写飞控仍走既有参数确认/围栏上传流程，本视图不自动写。
   */
  import { onDestroy } from 'svelte';
  import { analysisState, runAnalysis, cancelAnalysis } from '../../analysisFeed.svelte.ts';
  import { copyText, downloadText, parseParamText } from './analysisExport';
  import { t, currentLocale, type MessageKey } from '../../../lib/i18n/lang.svelte';
  import { buildParamChanges, writeParamChanges, type WriteOutcome } from './analysisParamApply';

  let { logPath, logKind }: { logPath: string; logKind: string } = $props();

  // ---------- 结果 schema 类型（字段均可选：后端保证形状，前端对缺失容错） ----------
  interface LatLon {
    lat: number;
    lon: number;
  }
  interface Bbox {
    south?: number;
    west?: number;
    north?: number;
    east?: number;
  }
  interface InputMetrics {
    type?: string;
    outer_vertex_count?: number;
    hole_count?: number;
    vertex_count?: number;
    area_m2?: number;
    perimeter_m?: number;
    centroid?: LatLon | null;
    bbox?: Bbox;
    self_intersection?: boolean;
    self_intersection_location?: Record<string, unknown> | null;
    holes_inside_outer?: boolean | null;
    center?: LatLon;
    radius_m?: number;
    center_source?: string;
  }
  interface RingOut {
    role?: string;
    index?: number;
    kind?: string;
    vertex_count?: number;
    area_m2?: number;
    centroid?: LatLon | null;
    self_intersection?: boolean;
    vertices?: LatLon[];
    circle?: { center?: LatLon; radius_m?: number };
  }
  interface SimplifiedGeom {
    type?: string;
    vertex_count?: number;
    area_m2?: number;
    perimeter_m?: number;
    centroid?: LatLon | null;
    bbox?: Bbox;
    self_intersection?: boolean;
    errors?: string[];
    circle?: { center?: LatLon; radius_m?: number } | null;
    vertices?: LatLon[];
    holes?: LatLon[][];
    hole_circles?: { center?: LatLon; radius_m?: number }[];
    rings?: RingOut[];
  }
  interface GeomOut {
    index?: number;
    name?: string;
    role?: string;
    source?: string;
    valid?: boolean;
    errors?: string[];
    warnings?: string[];
    input?: InputMetrics;
    simplified?: SimplifiedGeom | null;
  }
  interface Summary {
    geometry_count?: number;
    inclusion_count?: number;
    exclusion_count?: number;
    polygon_count?: number;
    circle_count?: number;
    input_valid?: boolean;
    simplified_valid?: boolean;
    simplification_applied?: boolean;
    circle_conversion_count?: number;
    input_vertex_count?: number;
    output_vertex_count?: number;
    output_polygon_ring_count?: number;
    output_circle_count?: number;
    waypoints_item_count?: number;
    input_inclusion_area_m2?: number;
    input_exclusion_area_m2?: number;
    input_net_area_m2?: number;
    output_inclusion_area_m2?: number;
    output_exclusion_area_m2?: number;
    output_net_area_m2?: number;
    centroid?: LatLon | null;
    output_centroid?: LatLon | null;
    self_intersection?: boolean;
  }
  interface ExportOut {
    waypoints_file_name?: string;
    waypoints_item_count?: number;
    waypoints_text?: string | null;
    param_file_name?: string;
    param_text?: string | null;
    params?: { name?: string; value?: number }[];
    fence_type_mask?: number | null;
    param_notes?: string[];
    rgcs_polygon?: { type?: string; return_point?: LatLon; vertices?: LatLon[] } | null;
    rgcs_polygon_source?: string | null;
    rgcs_polygon_notes?: string[];
    return_point?: LatLon | null;
    return_point_source?: string | null;
    return_point_inside?: boolean | null;
  }
  interface TrackInfo {
    point_count?: number;
    message?: string;
    first_fix_s?: number;
    last_fix_s?: number;
    window_start_s?: number;
    window_end_s?: number;
  }
  interface InputsEcho {
    simplify?: boolean;
    area_threshold_m2?: number;
    min_nodes?: number;
    max_nodes?: number;
    legacy_rotation?: boolean;
    circle_polygon_segments?: number;
    file_name?: string;
    inclusion_default?: boolean;
    return_point?: LatLon | null;
    log_used?: boolean;
    log_kind?: string | null;
    log_anchor?: { lat?: number; lon?: number; source?: string } | null;
    log_track?: TrackInfo | null;
  }
  interface GeoData {
    schema?: number;
    kind?: string;
    valid?: boolean;
    inputs?: InputsEcho;
    geometries?: GeomOut[];
    summary?: Summary;
    export?: ExportOut;
    warnings?: string[];
  }

  // ---------- 输入状态 ----------
  let verticesText = $state('');
  let circlesText = $state('');
  let simplify = $state(true);
  let areaThreshold = $state<string | number>(100);
  let minNodes = $state<string | number>(50);
  let maxNodes = $state<string | number>(250);
  let circleSegments = $state<string | number>(36);
  let legacyRotation = $state(true);
  let fileName = $state('geofence');
  let returnPoint = $state('');
  let logTrack = $state(false);
  let trackStart = $state<string | number>('');
  let trackEnd = $state<string | number>('');
  type UiNote = { key: MessageKey; params?: Record<string, string | number> };
  let note = $state<UiNote | null>(null);
  let inputError = $state<UiNote | null>(null);
  class InputNoteError extends Error {
    note: UiNote;
    constructor(note: UiNote) {
      super(note.key);
      this.note = note;
    }
  }
  function fail(key: MessageKey, params?: Record<string, string | number>): never {
    throw new InputNoteError({ key, params });
  }
  function errorNote(e: unknown): UiNote {
    return e instanceof InputNoteError
      ? e.note
      : { key: 'full.full-analysis-a.gf.err.unexpected', params: { msg: e instanceof Error ? e.message : String(e) } };
  }
  function noteText(n: UiNote | null): string {
    return n ? t(n.key, n.params) : '';
  }

  // ---------- 送入参数（仅 FENCE_ENABLE / FENCE_TYPE，显式确认 + 串行回执） ----------
  let showApply = $state(false);
  let applying = $state(false);
  let applyDone = $state(0);
  let applyTotal = $state(0);
  let applyError = $state('');
  let applyOk = $state(false);
  let stopRequested = $state(false);
  let applyOutcome = $state<WriteOutcome | null>(null);

  const job = $derived(
    analysisState.current['geofence_generator']
      ? analysisState.jobs[analysisState.current['geofence_generator']]
      : undefined
  );
  const data = $derived(job && job.status === 'done' ? (job.result as unknown as GeoData) : null);
  const canUseLog = $derived(logKind === 'dataflash' && logPath !== '');
  const summary = $derived(data?.summary ?? null);
  const geoms = $derived(data?.geometries ?? []);
  const ex = $derived(data?.export ?? null);
  const outputReady = $derived(data?.valid === true);
  const preview = $derived(buildPreview(data));
  const rgcsJson = $derived(ex?.rgcs_polygon ? JSON.stringify(ex.rgcs_polygon, null, 2) : '');
  const paramChanges = $derived(
    buildParamChanges(Object.fromEntries(parseParamText(ex?.param_text ?? '').map((p) => [p.name, p.value])))
  );
  const changedCount = $derived(paramChanges.filter((c) => c.changed).length);
  const baseName = $derived(data?.inputs?.file_name || 'geofence');

  onDestroy(() => {
    cancelAnalysis('geofence_generator');
  });

  // ---------- 小工具 ----------
  const isObj = (v: unknown): v is Record<string, unknown> => typeof v === 'object' && v !== null && !Array.isArray(v);

  function numOf(v: unknown): number | null {
    if (typeof v === 'number') return Number.isFinite(v) ? v : null;
    if (typeof v === 'string' && v.trim() !== '') {
      const n = Number(v);
      return Number.isFinite(n) ? n : null;
    }
    return null;
  }

  type NumOrBad = number | null | 'bad';
  function numField(v: string | number): NumOrBad {
    if (typeof v === 'number') return Number.isFinite(v) ? v : 'bad';
    if (v.trim() === '') return null;
    const n = Number(v);
    return Number.isFinite(n) ? n : 'bad';
  }
  function intField(v: string | number): NumOrBad {
    const n = numField(v);
    return typeof n === 'number' ? (Number.isInteger(n) ? n : 'bad') : n;
  }

  function fmtNum(v: number | null | undefined, d = 2): string {
    if (v === null || v === undefined || !Number.isFinite(v)) return '—';
    return v.toLocaleString('en-US', { minimumFractionDigits: d, maximumFractionDigits: d });
  }
  function fmtParam(v: number | null | undefined): string {
    if (v === null || v === undefined || !Number.isFinite(v)) return '—';
    return String(Number.isInteger(v) ? v : Number(v.toFixed(4)));
  }
  function fmtSec(v: number | null | undefined): string {
    return v === null || v === undefined || !Number.isFinite(v) ? '—' : v.toFixed(1);
  }
  function latlonText(p: LatLon | null | undefined, d = 6): string {
    return p && Number.isFinite(p.lat) && Number.isFinite(p.lon) ? p.lat.toFixed(d) + ', ' + p.lon.toFixed(d) : '—';
  }

  function roleLabel(v: string | undefined): string {
    if (v === 'inclusion') return t('full.full-analysis-a.gf.role.inclusion');
    if (v === 'exclusion') return t('full.full-analysis-a.gf.role.exclusion');
    return v ?? '—';
  }
  function sourceLabel(v: string | undefined): string {
    if (v === 'polygon') return t('full.full-analysis-a.gf.source.polygon');
    if (v === 'circle') return t('full.full-analysis-a.gf.source.circle');
    if (v === 'log_track') return t('full.full-analysis-a.gf.source.logTrack');
    return v ?? '—';
  }
  function typeLabel(v: string | undefined): string {
    if (v === 'polygon') return t('full.full-analysis-a.gf.type.polygon');
    if (v === 'circle') return t('full.full-analysis-a.gf.type.circle');
    return v ?? '—';
  }
  function returnSourceLabel(v: string | null | undefined): string {
    switch (v) {
      case 'params':
        return t('full.full-analysis-a.gf.returnSource.params');
      case 'centroid':
        return t('full.full-analysis-a.gf.returnSource.centroid');
      case 'vertex_mean':
        return t('full.full-analysis-a.gf.returnSource.vertexMean');
      case 'interior_scan':
        return t('full.full-analysis-a.gf.returnSource.interiorScan');
      case 'params_outside_fallback':
        return t('full.full-analysis-a.gf.returnSource.paramsOutside');
      case 'circle_center':
        return t('full.full-analysis-a.gf.returnSource.circleCenter');
      case 'outer_vertex_fallback':
        return t('full.full-analysis-a.gf.returnSource.outerVertex');
      default:
        return v || '—';
    }
  }
  const ANCHOR_LABEL: Record<string, string> = { home: 'HOME', gps: 'GPS', pos: 'POS' };
  function simplifiedLabel(sg: SimplifiedGeom | null | undefined): string {
    if (!sg) return '—';
    if (sg.type === 'circle')
      return t('full.full-analysis-a.gf.simplified.circle', { r: fmtNum(sg.circle?.radius_m, 2) });
    const parts = [t('full.full-analysis-a.gf.simplified.vertices', { n: sg.vertex_count ?? 0 })];
    if ((sg.holes?.length ?? 0) > 0)
      parts.push(t('full.full-analysis-a.gf.simplified.holes', { n: sg.holes?.length ?? 0 }));
    if ((sg.hole_circles?.length ?? 0) > 0)
      parts.push(t('full.full-analysis-a.gf.simplified.holeCircles', { n: sg.hole_circles?.length ?? 0 }));
    return parts.join(' · ');
  }

  // ---------- 输入解析（纯文本 / JSON / GeoJSON） ----------
  interface PolySpec {
    vertices: unknown;
    holes?: unknown;
    inclusion?: boolean;
    name?: string;
  }
  interface CircleSpec {
    center?: unknown;
    radius_m?: number;
    inclusion?: boolean;
    name?: string;
  }
  interface GeomSpec {
    polygons: PolySpec[];
    circles: CircleSpec[];
  }

  function parsePointLines(text: string, what: string): LatLon[] {
    const out: LatLon[] = [];
    let ln = 0;
    for (const raw of text.split(/\r?\n/)) {
      ln += 1;
      const line = raw.replace(/#.*$/, '').trim();
      if (line === '') continue;
      const parts = line.split(/[,\s;]+/).filter(Boolean);
      if (parts.length !== 2) fail('full.full-analysis-a.gf.err.pointCols', { what, ln, raw: raw.trim() });
      const lat = Number(parts[0]);
      const lon = Number(parts[1]);
      if (!Number.isFinite(lat) || !Number.isFinite(lon))
        fail('full.full-analysis-a.gf.err.pointNum', { what, ln, raw: raw.trim() });
      out.push({ lat, lon });
    }
    return out;
  }

  function geoRing(ring: unknown, where: string): LatLon[] {
    if (!Array.isArray(ring)) fail('full.full-analysis-a.gf.err.ringArray', { where });
    return ring.map((pt, i) => {
      if (!Array.isArray(pt) || pt.length < 2) fail('full.full-analysis-a.gf.err.ringPt', { where, i });
      const lon = numOf(pt[0]);
      const lat = numOf(pt[1]);
      if (lon === null || lat === null) fail('full.full-analysis-a.gf.err.ringNum', { where, i });
      return { lat, lon };
    });
  }

  /** GeoJSON（坐标顺序 [lon,lat]）→ 多边形规格；支持 Feature/FeatureCollection/Polygon/MultiPolygon/GeometryCollection。 */
  function geoJsonGeometry(g: unknown, spec: GeomSpec, depth = 0): boolean {
    if (!isObj(g) || depth > 8) return false;
    const type = typeof g.type === 'string' ? g.type : '';
    if (type === 'Feature') return geoJsonGeometry(g.geometry, spec, depth + 1);
    if (type === 'GeometryCollection') {
      let any = false;
      if (Array.isArray(g.geometries))
        for (const sub of g.geometries) any = geoJsonGeometry(sub, spec, depth + 1) || any;
      return any;
    }
    if (type === 'FeatureCollection') {
      let any = false;
      if (Array.isArray(g.features)) for (const f of g.features) any = geoJsonGeometry(f, spec, depth + 1) || any;
      return any;
    }
    if (type === 'Polygon') {
      if (!Array.isArray(g.coordinates) || g.coordinates.length === 0)
        fail('full.full-analysis-a.gf.err.geoPolyCoords');
      const outer = geoRing(g.coordinates[0], t('full.full-analysis-a.gf.label.outerRing'));
      const holes = g.coordinates
        .slice(1)
        .map((r, i) => geoRing(r, t('full.full-analysis-a.gf.label.hole', { i: i + 1 })));
      spec.polygons.push({ vertices: outer, holes: holes.length > 0 ? holes : undefined });
      return true;
    }
    if (type === 'MultiPolygon') {
      if (!Array.isArray(g.coordinates)) fail('full.full-analysis-a.gf.err.geoMultiCoords');
      let any = false;
      for (let i = 0; i < g.coordinates.length; i++) {
        const poly = g.coordinates[i];
        if (!Array.isArray(poly) || poly.length === 0) continue;
        const outer = geoRing(poly[0], t('full.full-analysis-a.gf.label.mpOuter', { i }));
        const holes = poly
          .slice(1)
          .map((r, k) => geoRing(r, t('full.full-analysis-a.gf.label.mpHole', { i, k: k + 1 })));
        spec.polygons.push({ vertices: outer, holes: holes.length > 0 ? holes : undefined });
        any = true;
      }
      return any;
    }
    return false;
  }

  function circlesFromJson(arr: unknown[], label: string): CircleSpec[] {
    return arr.map((el, i) => {
      if (!isObj(el)) fail('full.full-analysis-a.gf.err.circleItem', { label, i: i + 1 });
      const c: CircleSpec = {};
      if ('center' in el && el.center !== null && el.center !== undefined) c.center = el.center;
      const r = numOf(el.radius_m);
      if (r !== null) c.radius_m = r;
      if (typeof el.inclusion === 'boolean') c.inclusion = el.inclusion;
      if (typeof el.name === 'string') c.name = el.name;
      return c;
    });
  }

  /** 圆列表文本：每行「半径」或「lat,lon,半径」，可追加「排除」/「包含」；也可粘贴 JSON 数组。 */
  function parseCircleLines(text: string): CircleSpec[] {
    const out: CircleSpec[] = [];
    let ln = 0;
    for (const raw of text.split(/\r?\n/)) {
      ln += 1;
      const line = raw.replace(/#.*$/, '').trim();
      if (line === '') continue;
      const tokens = line.split(/[,\s;]+/).filter(Boolean);
      let inclusion = true;
      if (tokens.length > 1) {
        const last = tokens[tokens.length - 1].toLowerCase();
        if (['排除', '排除区', 'exclude', 'exclusion', 'excl'].includes(last)) {
          inclusion = false;
          tokens.pop();
        } else if (['包含', 'include', 'inclusion', 'incl'].includes(last)) {
          tokens.pop();
        }
      }
      const nums = tokens.map(Number);
      if (nums.some((n) => !Number.isFinite(n))) {
        fail('full.full-analysis-a.gf.err.circleLine', { ln, raw: raw.trim() });
      }
      if (nums.length === 1) {
        out.push({ center: 'log', radius_m: nums[0], inclusion });
      } else if (nums.length === 3) {
        out.push({ center: { lat: nums[0], lon: nums[1] }, radius_m: nums[2], inclusion });
      } else {
        fail('full.full-analysis-a.gf.err.circleLineM', { ln, raw: raw.trim() });
      }
    }
    return out;
  }

  function parseInputs(vertices: string, circles: string): GeomSpec {
    const spec: GeomSpec = { polygons: [], circles: [] };
    const vt = vertices.trim();
    if (vt !== '') {
      if (vt.startsWith('[') || vt.startsWith('{')) {
        let v: unknown;
        try {
          v = JSON.parse(vt);
        } catch (e) {
          fail('full.full-analysis-a.gf.err.jsonVertices', { msg: e instanceof Error ? e.message : String(e) });
        }
        if (isObj(v) && (Array.isArray(v.polygons) || Array.isArray(v.circles))) {
          if (Array.isArray(v.polygons)) {
            v.polygons.forEach((p, i) => {
              if (!isObj(p)) fail('full.full-analysis-a.gf.err.polyItem', { i });
              const poly: PolySpec = { vertices: p.vertices };
              if (p.holes !== undefined) poly.holes = p.holes;
              if (typeof p.inclusion === 'boolean') poly.inclusion = p.inclusion;
              if (typeof p.name === 'string') poly.name = p.name;
              spec.polygons.push(poly);
            });
          }
          if (Array.isArray(v.circles))
            spec.circles.push(...circlesFromJson(v.circles, t('full.full-analysis-a.gf.label.jsonCircles')));
        } else if (isObj(v) && geoJsonGeometry(v, spec)) {
          // GeoJSON：已展开为 polygons/holes
        } else if (isObj(v) && Array.isArray(v.vertices)) {
          const poly: PolySpec = { vertices: v.vertices };
          if (v.holes !== undefined) poly.holes = v.holes;
          if (typeof v.inclusion === 'boolean') poly.inclusion = v.inclusion;
          if (typeof v.name === 'string') poly.name = v.name;
          spec.polygons.push(poly);
        } else if (Array.isArray(v)) {
          if (v.length === 0) fail('full.full-analysis-a.gf.err.verticesEmpty');
          if (v.every((el) => isObj(el) && Array.isArray(el.vertices))) {
            for (const el of v) {
              const p = el as Record<string, unknown>;
              const poly: PolySpec = { vertices: p.vertices };
              if (p.holes !== undefined) poly.holes = p.holes;
              if (typeof p.inclusion === 'boolean') poly.inclusion = p.inclusion;
              if (typeof p.name === 'string') poly.name = p.name;
              spec.polygons.push(poly);
            }
          } else if (
            v.every(
              (el) => Array.isArray(el) && el.length === 2 && typeof el[0] === 'number' && typeof el[1] === 'number'
            )
          ) {
            // [lat,lon] 数组（与后端数组约定一致）
            spec.polygons.push({ vertices: v });
          } else if (v.every((el) => isObj(el) && 'lat' in el)) {
            spec.polygons.push({ vertices: v });
          } else if (v.every((el) => Array.isArray(el))) {
            // [[lat,lon],...] 的环数组：首个环为外环，其余为洞
            const rings = v as unknown[][];
            spec.polygons.push({ vertices: rings[0], holes: rings.slice(1) });
          } else {
            throw new Error(t('full.full-analysis-a.gf.err.verticesUnknownA'));
          }
        } else if (isObj(v) && typeof v.type === 'string') {
          throw new Error(t('full.full-analysis-a.gf.err.geoType', { type: v.type }));
        } else {
          throw new Error(t('full.full-analysis-a.gf.err.verticesUnknownB'));
        }
      } else {
        const pts = parsePointLines(vt, t('full.full-analysis-a.gf.label.vertices'));
        if (pts.length < 3) fail('full.full-analysis-a.gf.err.polyMin', { n: pts.length });
        spec.polygons.push({ vertices: pts });
      }
    }
    const ct = circles.trim();
    if (ct !== '') {
      if (ct.startsWith('[') || ct.startsWith('{')) {
        let v: unknown;
        try {
          v = JSON.parse(ct);
        } catch (e) {
          fail('full.full-analysis-a.gf.err.jsonCircles', { msg: e instanceof Error ? e.message : String(e) });
        }
        let arr: unknown[];
        if (Array.isArray(v)) arr = v;
        else if (isObj(v) && Array.isArray(v.circles)) arr = v.circles;
        else fail('full.full-analysis-a.gf.err.circleJsonShape');
        spec.circles.push(...circlesFromJson(arr, t('full.full-analysis-a.gf.label.circleJson')));
      } else {
        spec.circles.push(...parseCircleLines(ct));
      }
    }
    return spec;
  }

  function parseLatLonText(text: string, what: string): LatLon {
    const parts = text
      .trim()
      .split(/[,\s;]+/)
      .filter(Boolean);
    if (parts.length !== 2) fail('full.full-analysis-a.gf.err.latlonCols', { what });
    const lat = Number(parts[0]);
    const lon = Number(parts[1]);
    if (!Number.isFinite(lat) || !Number.isFinite(lon)) fail('full.full-analysis-a.gf.err.latlonNum', { what });
    return { lat, lon };
  }

  // ---------- SVG 预览（简化后几何；经度按中心纬度修正，上北下南） ----------
  const M_PER_DEG = 6378100 * (Math.PI / 180);
  interface PreviewShapePoly {
    kind: 'polygon';
    points: string;
    role: 'inclusion' | 'exclusion';
  }
  interface PreviewShapeCircle {
    kind: 'circle';
    cx: string;
    cy: string;
    r: string;
    role: 'inclusion' | 'exclusion';
  }
  type PreviewShape = PreviewShapePoly | PreviewShapeCircle;
  interface PreviewResult {
    shapes: PreviewShape[];
    viewBox: string;
    returnPoint: { x: string; y: string; r: string } | null;
    hasData: boolean;
    vertexCount: number;
    circleCount: number;
  }
  const EMPTY_PREVIEW: PreviewResult = {
    shapes: [],
    viewBox: '0 0 100 100',
    returnPoint: null,
    hasData: false,
    vertexCount: 0,
    circleCount: 0
  };

  function buildPreview(d: GeoData | null): PreviewResult {
    if (!d || d.valid !== true) return EMPTY_PREVIEW;
    interface RawShape {
      kind: 'polygon' | 'circle';
      role: 'inclusion' | 'exclusion';
      pts: LatLon[];
      center?: LatLon;
      radius_m?: number;
    }
    const raw: RawShape[] = [];
    for (const g of d.geometries ?? []) {
      const sg = g.simplified;
      if (!sg) continue;
      const outerRole: 'inclusion' | 'exclusion' = g.role === 'exclusion' ? 'exclusion' : 'inclusion';
      const rings = sg.rings ?? [];
      if (rings.length > 0) {
        for (const r of rings) {
          const role: 'inclusion' | 'exclusion' = r.role === 'outer' ? outerRole : 'exclusion';
          if (r.kind === 'circle' && r.circle?.center) {
            raw.push({
              kind: 'circle',
              role,
              pts: [],
              center: r.circle.center,
              radius_m: r.circle.radius_m ?? 0
            });
          } else if (r.vertices && r.vertices.length >= 3) {
            raw.push({ kind: 'polygon', role, pts: r.vertices });
          }
        }
      } else {
        if (sg.vertices && sg.vertices.length >= 3) raw.push({ kind: 'polygon', role: outerRole, pts: sg.vertices });
        for (const h of sg.holes ?? []) {
          if (h.length >= 3) raw.push({ kind: 'polygon', role: 'exclusion', pts: h });
        }
        if (sg.circle?.center) {
          raw.push({
            kind: 'circle',
            role: outerRole,
            pts: [],
            center: sg.circle.center,
            radius_m: sg.circle.radius_m ?? 0
          });
        }
      }
    }
    if (raw.length === 0) return EMPTY_PREVIEW;
    let minLat = Infinity;
    let maxLat = -Infinity;
    for (const s of raw) {
      if (s.kind === 'circle' && s.center) {
        const dlat = (s.radius_m ?? 0) / M_PER_DEG;
        minLat = Math.min(minLat, s.center.lat - dlat);
        maxLat = Math.max(maxLat, s.center.lat + dlat);
      } else {
        for (const p of s.pts) {
          minLat = Math.min(minLat, p.lat);
          maxLat = Math.max(maxLat, p.lat);
        }
      }
    }
    if (!Number.isFinite(minLat) || !Number.isFinite(maxLat)) return EMPTY_PREVIEW;
    const latRef = (minLat + maxLat) / 2;
    const cosLat = Math.max(0.01, Math.cos((latRef * Math.PI) / 180));
    const tf = (p: LatLon) => ({ x: p.lon * cosLat, y: -p.lat });
    let minX = Infinity;
    let maxX = -Infinity;
    let minY = Infinity;
    let maxY = -Infinity;
    const grow = (x: number, y: number): void => {
      minX = Math.min(minX, x);
      maxX = Math.max(maxX, x);
      minY = Math.min(minY, y);
      maxY = Math.max(maxY, y);
    };
    const shapes: PreviewShape[] = [];
    let vertexCount = 0;
    let circleCount = 0;
    for (const s of raw) {
      if (s.kind === 'circle' && s.center) {
        const c = tf(s.center);
        const rad = Math.max(0, s.radius_m ?? 0) / M_PER_DEG;
        grow(c.x - rad, c.y - rad);
        grow(c.x + rad, c.y + rad);
        shapes.push({ kind: 'circle', cx: c.x.toFixed(6), cy: c.y.toFixed(6), r: rad.toFixed(7), role: s.role });
        circleCount += 1;
      } else {
        vertexCount += s.pts.length;
        const points = s.pts
          .map((p) => {
            const q = tf(p);
            grow(q.x, q.y);
            return q.x.toFixed(6) + ',' + q.y.toFixed(6);
          })
          .join(' ');
        shapes.push({ kind: 'polygon', points, role: s.role });
      }
    }
    if (!Number.isFinite(minX) || !Number.isFinite(maxX) || !Number.isFinite(minY) || !Number.isFinite(maxY)) {
      return EMPTY_PREVIEW;
    }
    if (maxX - minX < 1e-9) {
      minX -= 0.0005;
      maxX += 0.0005;
    }
    if (maxY - minY < 1e-9) {
      minY -= 0.0005;
      maxY += 0.0005;
    }
    const spanX = maxX - minX;
    const spanY = maxY - minY;
    const pad = Math.max(spanX, spanY) * 0.08;
    const vx = minX - pad;
    const vy = minY - pad;
    const vw = spanX + 2 * pad;
    const vh = spanY + 2 * pad;
    let rp: PreviewResult['returnPoint'] = null;
    const rpp = d.export?.return_point;
    if (rpp && Number.isFinite(rpp.lat) && Number.isFinite(rpp.lon)) {
      const q = tf(rpp);
      rp = { x: q.x.toFixed(6), y: q.y.toFixed(6), r: (Math.max(vw, vh) * 0.018).toFixed(7) };
    }
    return {
      shapes,
      viewBox: vx.toFixed(6) + ' ' + vy.toFixed(6) + ' ' + vw.toFixed(6) + ' ' + vh.toFixed(6),
      returnPoint: rp,
      hasData: true,
      vertexCount,
      circleCount
    };
  }

  // ---------- 运行 ----------
  function start(): void {
    note = null;
    inputError = null;
    showApply = false;
    applyOk = false;
    applyError = '';
    let spec: GeomSpec;
    try {
      spec = parseInputs(verticesText, circlesText);
    } catch (e) {
      inputError = errorNote(e);
      return;
    }
    const p: Record<string, unknown> = {};
    if (spec.polygons.length > 0) p.polygons = spec.polygons;
    if (spec.circles.length > 0) p.circles = spec.circles;
    if (logTrack) {
      if (!canUseLog) {
        inputError = { key: 'full.full-analysis-a.gf.err.logTrackNeedsBin' };
        return;
      }
      p.log_track = true;
      const ts = numField(trackStart);
      const te = numField(trackEnd);
      if (ts === 'bad' || te === 'bad') {
        inputError = { key: 'full.full-analysis-a.gf.err.trackNum' };
        return;
      }
      if (ts !== null && ts < 0) {
        inputError = { key: 'full.full-analysis-a.gf.err.trackStartNeg' };
        return;
      }
      if (te !== null && te < 0) {
        inputError = { key: 'full.full-analysis-a.gf.err.trackEndNeg' };
        return;
      }
      if (ts !== null && te !== null && te <= ts) {
        inputError = { key: 'full.full-analysis-a.gf.err.trackOrder' };
        return;
      }
      if (ts !== null) p.track_start_s = ts;
      if (te !== null) p.track_end_s = te;
    }
    if (spec.polygons.length === 0 && spec.circles.length === 0 && !logTrack) {
      inputError = { key: 'full.full-analysis-a.gf.err.needGeom' };
      return;
    }
    for (const c of spec.circles) {
      const center = c.center;
      const fromLog =
        center === undefined || center === null || center === 'log' || center === 'home' || center === 'auto';
      if (fromLog && !canUseLog) {
        inputError = { key: 'full.full-analysis-a.gf.err.circleCenter' };
        return;
      }
    }
    p.simplify = simplify;
    p.legacy_rotation = legacyRotation;
    const at = numField(areaThreshold);
    if (at === 'bad') {
      inputError = { key: 'full.full-analysis-a.gf.err.areaNum' };
      return;
    }
    if (at !== null) p.area_threshold_m2 = at;
    const mn = intField(minNodes);
    if (mn === 'bad') {
      inputError = { key: 'full.full-analysis-a.gf.err.minInt' };
      return;
    }
    if (mn !== null) p.min_nodes = mn;
    const mx = intField(maxNodes);
    if (mx === 'bad') {
      inputError = { key: 'full.full-analysis-a.gf.err.maxInt' };
      return;
    }
    if (mx !== null) p.max_nodes = mx;
    if (mn !== null && mx !== null && mx < mn) {
      inputError = { key: 'full.full-analysis-a.gf.err.maxMin' };
      return;
    }
    const cs = intField(circleSegments);
    if (cs === 'bad') {
      inputError = { key: 'full.full-analysis-a.gf.err.csInt' };
      return;
    }
    if (cs !== null) {
      if (cs !== 0 && (cs < 8 || cs > 253)) {
        inputError = { key: 'full.full-analysis-a.gf.err.csRange' };
        return;
      }
      p.circle_polygon_segments = cs;
    }
    const fn = fileName.trim();
    if (fn !== '') p.file_name = fn;
    if (returnPoint.trim() !== '') {
      try {
        p.return_point = parseLatLonText(returnPoint, t('full.full-analysis-a.gf.label.returnPoint'));
      } catch (e) {
        inputError = errorNote(e);
        return;
      }
    }
    runAnalysis('geofence_generator', p);
  }

  const VERT_PLACEHOLDER = '47.0000,8.0000\n47.0000,8.0020\n47.0020,8.0020\n47.0020,8.0000';
  const CIRCLE_PLACEHOLDER = $derived(t('full.full-analysis-a.gf.placeholder.circle'));
  const SAMPLE_POLYGON = VERT_PLACEHOLDER;
  function fillSample(): void {
    verticesText = SAMPLE_POLYGON;
    inputError = null;
    note = { key: 'full.full-analysis-a.gf.note.samplePolygon' };
  }
  function fillSampleCircle(): void {
    circlesText = '47.0010, 8.0010, 60';
    inputError = null;
    note = { key: 'full.full-analysis-a.gf.note.sampleCircle' };
  }
  function clearInputs(): void {
    verticesText = '';
    circlesText = '';
    inputError = null;
    note = null;
  }

  // ---------- 导出 / 复制 / 下载 ----------
  async function copyWaypoints(): Promise<void> {
    if (!ex?.waypoints_text) return;
    note = (await copyText(ex.waypoints_text))
      ? { key: 'full.full-analysis-a.gf.note.copiedWaypoints' }
      : { key: 'full.full-analysis-a.gf.note.copyFailed' };
  }
  function downloadWaypoints(): void {
    if (ex?.waypoints_text) downloadText(ex.waypoints_file_name || 'geofence.waypoints', ex.waypoints_text);
  }
  async function copyRgcs(): Promise<void> {
    if (!ex?.rgcs_polygon) return;
    note = (await copyText(rgcsJson))
      ? { key: 'full.full-analysis-a.gf.note.copiedRgcs' }
      : { key: 'full.full-analysis-a.gf.note.copyFailed' };
  }
  function downloadRgcs(): void {
    if (ex?.rgcs_polygon) downloadText(baseName + '.fence.json', rgcsJson, 'application/json;charset=utf-8');
  }
  async function copyParam(): Promise<void> {
    if (!ex?.param_text) return;
    note = (await copyText(ex.param_text))
      ? { key: 'full.full-analysis-a.gf.note.copiedParam' }
      : { key: 'full.full-analysis-a.gf.note.copyFailed' };
  }
  function downloadParam(): void {
    if (ex?.param_text) downloadText(ex.param_file_name || baseName + '.param', ex.param_text);
  }

  async function confirmApply(): Promise<void> {
    if (applying) return;
    applying = true;
    stopRequested = false;
    applyError = '';
    applyOk = false;
    applyDone = 0;
    applyTotal = changedCount;
    const out = await writeParamChanges(
      paramChanges,
      (d, t) => {
        applyDone = d;
        applyTotal = t;
      },
      () => stopRequested,
      currentLocale()
    );
    applyOutcome = out;
    applying = false;
    applyOk = out.ok;
    if (!out.ok) applyError = out.error;
  }
</script>

<div class="xv" id="gf-view">
  <div class="logline">
    {#if canUseLog}
      {t('full.full-analysis-a.gf.logline.binBefore')}<b>{logPath}</b>{t('full.full-analysis-a.gf.logline.binAfter')}
    {:else if logPath === ''}
      {t('full.full-analysis-a.gf.logline.none')}
    {:else}
      {t('full.full-analysis-a.gf.logline.otherBefore')}<b>
        {logKind || t('full.full-analysis-a.gf.logline.unknown')}
      </b>{t('full.full-analysis-a.gf.logline.otherAfter')}
    {/if}
  </div>

  <div class="panel inputpanel">
    <div class="ph">{t('full.full-analysis-a.gf.geom.title')}</div>
    <div class="fieldrow">
      <label class="fld grow">
        <span class="flabel">
          {t('full.full-analysis-a.gf.vertices.label')} <em>{t('full.full-analysis-a.gf.vertices.hint')}</em>
        </span>
        <textarea id="gf-vertices" rows="6" spellcheck="false" placeholder={VERT_PLACEHOLDER} bind:value={verticesText}
        ></textarea>
      </label>
      <label class="fld grow">
        <span class="flabel">
          {t('full.full-analysis-a.gf.circles.label')} <em>{t('full.full-analysis-a.gf.circles.hint')}</em>
        </span>
        <textarea id="gf-circles" rows="6" spellcheck="false" placeholder={CIRCLE_PLACEHOLDER} bind:value={circlesText}
        ></textarea>
      </label>
    </div>
    <div class="crow">
      <button type="button" class="btn" id="gf-fill-sample" onclick={fillSample}>
        {t('full.full-analysis-a.gf.btn.fillPolygon')}
      </button>
      <button type="button" class="btn" id="gf-fill-circle" onclick={fillSampleCircle}>
        {t('full.full-analysis-a.gf.btn.fillCircle')}
      </button>
      <button type="button" class="btn" id="gf-clear" onclick={clearInputs}>
        {t('full.full-analysis-a.gf.btn.clear')}
      </button>
      <span class="dim small">
        {t('full.full-analysis-a.gf.jsonNote.before')}<code>{'{vertices,holes}'}</code>{t(
          'full.full-analysis-a.gf.jsonNote.mid'
        )}<code>{'{polygons,circles}'}</code>{t('full.full-analysis-a.gf.jsonNote.after')}
      </span>
    </div>

    <details class="adv" id="gf-options">
      <summary>{t('full.full-analysis-a.gf.options.title')}</summary>
      <div class="crow">
        <label class="chk">
          <input id="gf-simplify" type="checkbox" bind:checked={simplify} />{t('full.full-analysis-a.gf.opt.simplify')}
        </label>
        <label>
          {t('full.full-analysis-a.gf.opt.areaThreshold')}<input
            id="gf-area-threshold"
            type="number"
            min="0"
            step="10"
            bind:value={areaThreshold}
            disabled={!simplify}
          />
        </label>
        <label>
          {t('full.full-analysis-a.gf.opt.minNodes')}<input
            id="gf-min-nodes"
            type="number"
            min="3"
            max="253"
            step="1"
            bind:value={minNodes}
            disabled={!simplify}
          />
        </label>
        <label>
          {t('full.full-analysis-a.gf.opt.maxNodes')}<input
            id="gf-max-nodes"
            type="number"
            min="3"
            max="253"
            step="1"
            bind:value={maxNodes}
            disabled={!simplify}
          />
        </label>
        <label>
          {t('full.full-analysis-a.gf.opt.circleSegments')}<input
            id="gf-circle-segments"
            type="number"
            min="0"
            max="253"
            step="1"
            bind:value={circleSegments}
          />
        </label>
        <label class="chk">
          <input id="gf-legacy-rotation" type="checkbox" bind:checked={legacyRotation} disabled={!simplify} />{t(
            'full.full-analysis-a.gf.opt.legacyRotation'
          )}
        </label>
        <label>
          {t('full.full-analysis-a.gf.opt.fileName')}<input
            id="gf-file-name"
            class="txt"
            type="text"
            bind:value={fileName}
            placeholder="geofence"
          />
        </label>
        <label>
          {t('full.full-analysis-a.gf.opt.returnPoint')}<input
            id="gf-return-point"
            class="txt"
            type="text"
            bind:value={returnPoint}
            placeholder={t('full.full-analysis-a.gf.opt.returnPlaceholder')}
          />
        </label>
      </div>
      <div class="dim small">
        {t('full.full-analysis-a.gf.options.note')}
      </div>
    </details>

    <div class="crow logtrack">
      <label class="chk">
        <input id="gf-log-track" type="checkbox" bind:checked={logTrack} disabled={!canUseLog} />{t(
          'full.full-analysis-a.gf.opt.logTrack'
        )}
      </label>
      {#if logTrack}
        <label>
          {t('full.full-analysis-a.gf.opt.trackStart')}<input
            id="gf-track-start"
            type="number"
            min="0"
            step="1"
            placeholder={t('full.full-analysis-a.gf.opt.all')}
            bind:value={trackStart}
          />
        </label>
        <label>
          {t('full.full-analysis-a.gf.opt.trackEnd')}<input
            id="gf-track-end"
            type="number"
            min="0"
            step="1"
            placeholder={t('full.full-analysis-a.gf.opt.all')}
            bind:value={trackEnd}
          />
        </label>
      {/if}
      {#if !canUseLog}<span class="dim small">{t('full.full-analysis-a.gf.opt.logTrackHint')}</span>{/if}
    </div>

    <div class="runbar">
      <button type="button" class="btn primary" id="gf-run" onclick={start} disabled={job?.status === 'running'}>
        {job?.status === 'running'
          ? t('full.full-analysis-a.gf.run.generating')
          : job
            ? t('full.full-analysis-a.gf.run.regenerate')
            : t('full.full-analysis-a.gf.run.generate')}
      </button>
      {#if job?.status === 'running'}
        <button type="button" class="btn" id="gf-cancel" onclick={() => cancelAnalysis('geofence_generator')}>
          {t('full.full-analysis-a.gf.run.cancel')}
        </button>
        <div class="prog"><div class="pfill" style="width:{job.pct}%"></div></div>
        <span class="stage">{job.stage} · {job.pct.toFixed(0)}%</span>
      {:else if job?.status === 'done'}
        <span class="ok" id="gf-done">{t('full.full-analysis-a.gf.run.done', { ms: job.elapsedMs })}</span>
      {/if}
      {#if note}<span class="note" id="gf-note">{noteText(note)}</span>{/if}
    </div>
    {#if inputError}<div class="errbox" id="gf-input-error">
        {t('full.full-analysis-a.gf.inputErrorPrefix')}{noteText(inputError)}
      </div>{/if}
    {#if job?.status === 'error'}
      <div class="errbox" id="gf-job-error">
        {t('full.full-analysis-a.gf.jobFailedPrefix')}{job.error} <span class="code">{job.code}</span>
      </div>
    {/if}
  </div>

  {#if data}
    <div id="gf-result">
      <div class="resulthead">
        {#if data.valid}
          <span class="badge okb">{t('full.full-analysis-a.gf.result.valid')}</span>
        {:else}
          <span class="badge errb">{t('full.full-analysis-a.gf.result.invalid')}</span>
        {/if}
        {#if summary?.self_intersection}<span class="badge errb">
            {t('full.full-analysis-a.gf.result.selfIntersection')}
          </span>{/if}
        <span class="dim small">{t('full.full-analysis-a.gf.result.stale')}</span>
      </div>

      {#if data.warnings?.length}
        <div class="warnbox">
          <b>{t('full.full-analysis-a.gf.warnings')}</b>
          {#each data.warnings as w, i (i)}<div>· {w}</div>{/each}
        </div>
      {/if}

      {#if summary}
        <div class="cards">
          <div class="card">
            <span class="cl">{t('full.full-analysis-a.gf.card.geometry')}</span>
            <span class="cv">
              {summary.geometry_count ?? 0}
              <i>
                {t('full.full-analysis-a.gf.card.inclExcl', {
                  incl: summary.inclusion_count ?? 0,
                  excl: summary.exclusion_count ?? 0
                })}
              </i>
            </span>
          </div>
          <div class="card">
            <span class="cl">{t('full.full-analysis-a.gf.card.inputVertices')}</span>
            <span class="cv">
              {summary.input_vertex_count ?? 0}
              <i>
                {t('full.full-analysis-a.gf.card.inputCounts', {
                  poly: summary.polygon_count ?? 0,
                  circle: summary.circle_count ?? 0
                })}
              </i>
            </span>
          </div>
          <div class="card">
            <span class="cl">{t('full.full-analysis-a.gf.card.outputVertices')}</span>
            <span class="cv">
              {#if outputReady}{summary.output_vertex_count ?? 0}{:else}—{/if}
              <i>
                {t('full.full-analysis-a.gf.card.outputCounts', {
                  rings: summary.output_polygon_ring_count ?? 0,
                  circles: summary.output_circle_count ?? 0
                })}
              </i>
            </span>
          </div>
          <div class="card">
            <span class="cl">{t('full.full-analysis-a.gf.card.inputArea')}</span>
            <span class="cv">{fmtNum(summary.input_net_area_m2, 2)} <i>m²</i></span>
          </div>
          <div class="card">
            <span class="cl">{t('full.full-analysis-a.gf.card.outputArea')}</span>
            <span class="cv">
              {#if outputReady}{fmtNum(summary.output_net_area_m2, 2)}{:else}—{/if} <i>m²</i>
            </span>
          </div>
          <div class="card">
            <span class="cl">{t('full.full-analysis-a.gf.card.centroid')}</span>
            <span class="cv sm">{latlonText(summary.centroid, 6)}</span>
          </div>
          <div class="card">
            <span class="cl">{t('full.full-analysis-a.gf.card.simplify')}</span>
            <span class="cv">
              {summary.simplification_applied
                ? t('full.full-analysis-a.gf.card.simplified')
                : t('full.full-analysis-a.gf.card.notSimplified')}
              <i>{t('full.full-analysis-a.gf.card.circleConversions', { n: summary.circle_conversion_count ?? 0 })}</i>
            </span>
          </div>
        </div>

        <div class="summary">
          <span>
            <b>{t('full.full-analysis-a.gf.summary.optionsTitle')}</b>
            {data.inputs?.simplify ? t('full.full-analysis-a.gf.opt.on') : t('full.full-analysis-a.gf.opt.off')}{t(
              'full.full-analysis-a.gf.summary.options',
              {
                threshold: fmtNum(data.inputs?.area_threshold_m2, 0),
                min: data.inputs?.min_nodes ?? '—',
                max: data.inputs?.max_nodes ?? '—',
                order: data.inputs?.legacy_rotation ? t('full.full-analysis-a.gf.summary.upstreamOrder') : '',
                segments: data.inputs?.circle_polygon_segments ?? 0,
                fileName: data.inputs?.file_name ?? 'geofence'
              }
            )}
          </span>
          {#if data.inputs?.log_track}
            <span>
              <b>{t('full.full-analysis-a.gf.summary.logTrack')}</b>
              {t('full.full-analysis-a.gf.summary.trackPoints', {
                n: data.inputs.log_track.point_count ?? 0,
                first: fmtSec(data.inputs.log_track.first_fix_s),
                last: fmtSec(data.inputs.log_track.last_fix_s)
              })}
              {#if data.inputs.log_track.window_start_s !== undefined && data.inputs.log_track.window_end_s !== undefined}
                {t('full.full-analysis-a.gf.summary.trackWindow', {
                  start: fmtSec(data.inputs.log_track.window_start_s),
                  end: fmtSec(data.inputs.log_track.window_end_s)
                })}
              {/if}
            </span>
          {/if}
          {#if data.inputs?.log_anchor}
            <span>
              <b>{t('full.full-analysis-a.gf.summary.logAnchor')}</b>
              {latlonText({ lat: data.inputs.log_anchor.lat ?? 0, lon: data.inputs.log_anchor.lon ?? 0 }, 7)}
              <em>{ANCHOR_LABEL[data.inputs.log_anchor.source ?? ''] ?? data.inputs.log_anchor.source ?? ''}</em>
            </span>
          {/if}
        </div>
      {/if}

      <div class="panel">
        <div class="ph">{t('full.full-analysis-a.gf.geoms.title', { n: geoms.length })}</div>
        <div class="tscroll">
          <table class="tbl">
            <thead>
              <tr>
                <th>#</th><th>{t('full.full-analysis-a.gf.geoms.name')}</th><th>
                  {t('full.full-analysis-a.gf.geoms.role')}
                </th><th>{t('full.full-analysis-a.gf.geoms.source')}</th><th>
                  {t('full.full-analysis-a.gf.geoms.input')}
                </th><th>{t('full.full-analysis-a.gf.geoms.inputArea')}</th><th>
                  {t('full.full-analysis-a.gf.geoms.simplified')}
                </th><th>
                  {t('full.full-analysis-a.gf.geoms.outputArea')}
                </th><th>{t('full.full-analysis-a.gf.geoms.status')}</th>
              </tr>
            </thead>
            <tbody>
              {#each geoms as g, i (g.index ?? i)}
                <tr class:bad={g.valid === false}>
                  <td>{(g.index ?? i) + 1}</td>
                  <td class="mono">{g.name ?? '—'}</td>
                  <td>{roleLabel(g.role)}</td>
                  <td>{sourceLabel(g.source)}</td>
                  <td>
                    {typeLabel(g.input?.type)}{#if g.input?.hole_count}
                      · {t('full.full-analysis-a.gf.geoms.holes', {
                        n: g.input.hole_count
                      })}{/if}{#if g.input?.radius_m !== undefined}
                      · r={fmtNum(g.input.radius_m, 1)} m{/if}
                  </td>
                  <td>{fmtNum(g.input?.area_m2, 2)}</td>
                  <td>{g.simplified ? simplifiedLabel(g.simplified) : '—'}</td>
                  <td>{g.simplified ? fmtNum(g.simplified.area_m2, 2) : '—'}</td>
                  <td class:good={g.valid !== false} class:bad={g.valid === false}>
                    {g.valid === false
                      ? t('full.full-analysis-a.gf.geoms.invalid')
                      : t('full.full-analysis-a.gf.geoms.valid')}
                  </td>
                </tr>
              {/each}
            </tbody>
          </table>
        </div>
        {#each geoms as g, i (g.index ?? i)}
          {#if g.errors?.length}
            <div class="errbox">
              <b>{g.name ?? t('full.full-analysis-a.gf.geoms.defaultName', { n: (g.index ?? i) + 1 })}</b>
              {#each g.errors as e, k (k)}<div>· {e}</div>{/each}
            </div>
          {/if}
        {/each}
      </div>

      <div class="panel">
        <div class="ph">
          {t('full.full-analysis-a.gf.preview.title')}
          <span class="dim small">
            {t('full.full-analysis-a.gf.preview.subBefore')}{preview.hasData
              ? t('full.full-analysis-a.gf.preview.legend', {
                  vertices: preview.vertexCount,
                  circles: preview.circleCount
                })
              : t('full.full-analysis-a.gf.preview.noGeom')}{t('full.full-analysis-a.gf.preview.subAfter')}
          </span>
        </div>
        {#if preview.hasData}
          <div class="mapwrap" id="gf-preview">
            <svg
              viewBox={preview.viewBox}
              preserveAspectRatio="xMidYMid meet"
              role="img"
              aria-label={t('full.full-analysis-a.gf.preview.title')}
            >
              {#each preview.shapes as s, i (i)}
                {#if s.kind === 'circle'}
                  <circle cx={s.cx} cy={s.cy} r={s.r} class="shape {s.role}" vector-effect="non-scaling-stroke" />
                {:else}
                  <polygon points={s.points} class="shape {s.role}" vector-effect="non-scaling-stroke" />
                {/if}
              {/each}
              {#if preview.returnPoint}
                <circle
                  cx={preview.returnPoint.x}
                  cy={preview.returnPoint.y}
                  r={preview.returnPoint.r}
                  class="rp"
                  vector-effect="non-scaling-stroke"
                >
                  <title>{t('full.full-analysis-a.gf.preview.returnPoint')}</title>
                </circle>
              {/if}
            </svg>
          </div>
          <div class="legendrow">
            <span><i class="sw inc"></i>{t('full.full-analysis-a.gf.preview.legendInclusion')}</span>
            <span><i class="sw exc"></i>{t('full.full-analysis-a.gf.preview.legendExclusion')}</span>
            <span><i class="sw rpdot"></i>{t('full.full-analysis-a.gf.preview.legendReturn')}</span>
          </div>
        {:else}
          <div class="hint">
            {t('full.full-analysis-a.gf.preview.none')}
          </div>
        {/if}
      </div>

      {#if ex}
        {#if ex.waypoints_text}
          <div class="panel">
            <div class="ph">
              {t('full.full-analysis-a.gf.waypoints.title', {
                n: ex.waypoints_item_count ?? 0,
                name: ex.waypoints_file_name ?? 'geofence.waypoints'
              })}
            </div>
            <pre class="raw" id="gf-waypoints">{ex.waypoints_text}</pre>
            <div class="acts">
              <button type="button" class="btn" id="gf-copy-waypoints" onclick={() => void copyWaypoints()}>
                {t('full.full-analysis-a.gf.waypoints.copy')}
              </button>
              <button type="button" class="btn" id="gf-download-waypoints" onclick={downloadWaypoints}>
                {t('full.full-analysis-a.gf.waypoints.download')}
              </button>
            </div>
            <div class="dim small">
              {t('full.full-analysis-a.gf.waypoints.note')}
            </div>
          </div>
        {/if}

        <div class="panel">
          <div class="ph">{t('full.full-analysis-a.gf.rgcs.title')}</div>
          {#if ex.rgcs_polygon}
            <pre class="raw" id="gf-rgcs">{rgcsJson}</pre>
            <div class="acts">
              <button type="button" class="btn primary" id="gf-copy-rgcs" onclick={() => void copyRgcs()}>
                {t('full.full-analysis-a.gf.rgcs.copy')}
              </button>
              <button type="button" class="btn" id="gf-download-rgcs" onclick={downloadRgcs}>
                {t('full.full-analysis-a.gf.rgcs.download')}
              </button>
            </div>
            <div class="dim small">
              {t('full.full-analysis-a.gf.rgcs.noteBefore')}{returnSourceLabel(
                ex.return_point_source
              )}{ex.return_point_inside === false ? t('full.full-analysis-a.gf.rgcs.outside') : ''}{t(
                'full.full-analysis-a.gf.rgcs.noteAfter'
              )}
            </div>
            {#each ex.rgcs_polygon_notes ?? [] as n, i (i)}<div class="dim small">· {n}</div>{/each}
          {:else}
            {#each ex.rgcs_polygon_notes ?? [] as n, i (i)}<div class="warnline">· {n}</div>{/each}
            {#if (ex.rgcs_polygon_notes ?? []).length === 0}<div class="dim small">
                {t('full.full-analysis-a.gf.rgcs.none')}
              </div>{/if}
          {/if}
        </div>

        {#if ex.param_text}
          <div class="panel">
            <div class="ph">
              {t('full.full-analysis-a.gf.param.title', {
                name: ex.param_file_name ?? 'geofence.param'
              })}
            </div>
            <div class="two">
              <div>
                <pre class="raw param" id="gf-param">{ex.param_text}</pre>
                <div class="acts">
                  <button type="button" class="btn" id="gf-copy-param" onclick={() => void copyParam()}>
                    {t('full.full-analysis-a.gf.param.copy')}
                  </button>
                  <button type="button" class="btn" id="gf-download-param" onclick={downloadParam}>
                    {t('full.full-analysis-a.gf.param.download')}
                  </button>
                  <button
                    type="button"
                    class="btn"
                    id="gf-apply-toggle"
                    onclick={() => {
                      showApply = !showApply;
                      applyOk = false;
                      applyError = '';
                    }}
                    disabled={changedCount === 0}
                  >
                    {t('full.full-analysis-a.gf.apply.open')}
                  </button>
                </div>
              </div>
              <div>
                <table class="tbl">
                  <thead>
                    <tr>
                      <th>{t('full.full-analysis-a.gf.apply.colParam')}</th><th>
                        {t('full.full-analysis-a.gf.apply.colCurrent')}
                      </th><th>{t('full.full-analysis-a.gf.apply.colNext')}</th><th></th>
                    </tr>
                  </thead>
                  <tbody>
                    {#each paramChanges as c (c.name)}
                      <tr class:changed={c.changed}>
                        <td class="mono">{c.name}</td>
                        <td>{fmtParam(c.current)}</td>
                        <td class:new={c.changed}>{fmtParam(c.value)}</td>
                        <td>
                          {c.changed
                            ? t('full.full-analysis-a.gf.apply.changed')
                            : t('full.full-analysis-a.gf.apply.same')}
                        </td>
                      </tr>
                    {/each}
                  </tbody>
                </table>
                {#if paramChanges.length === 0}<div class="dim small">
                    {t('full.full-analysis-a.gf.apply.noParams')}
                  </div>{/if}
              </div>
            </div>
            {#each ex.param_notes ?? [] as n, i (i)}<div class="dim small">· {n}</div>{/each}

            {#if showApply}
              <div class="applybox" id="gf-apply">
                <div class="ph">
                  {t('full.full-analysis-a.gf.apply.title', { n: changedCount })}
                </div>
                {#if applying}
                  <div class="prog">
                    <div class="pfill" style="width:{(applyDone / Math.max(1, applyTotal)) * 100}%"></div>
                  </div>
                  <div class="dim small">
                    {t('full.full-analysis-a.gf.apply.progress', { done: applyDone, total: applyTotal })}
                  </div>
                  <button type="button" class="btn danger" onclick={() => (stopRequested = true)}>
                    {t('full.full-analysis-a.gf.apply.stopAfter')}
                  </button>
                {:else if applyOk}
                  <div class="ok">
                    {t('full.full-analysis-a.gf.apply.done', { n: applyOutcome?.written ?? applyDone })}
                  </div>
                {:else}
                  {#if applyError}<div class="errbox">{applyError}</div>{/if}
                  <div class="warnbox">
                    {t('full.full-analysis-a.gf.apply.warn')}
                  </div>
                  <div class="dim small">
                    {t('full.full-analysis-a.gf.apply.note')}
                  </div>
                  <div class="acts">
                    <button type="button" class="btn primary" id="gf-apply-confirm" onclick={() => void confirmApply()}>
                      {t('full.full-analysis-a.gf.apply.confirm', { n: changedCount })}
                    </button>
                    <button type="button" class="btn" onclick={() => (showApply = false)}>
                      {t('full.full-analysis-a.gf.run.cancel')}
                    </button>
                  </div>
                {/if}
              </div>
            {/if}
          </div>
        {/if}
      {/if}

      {#if ex && !ex.waypoints_text && !ex.rgcs_polygon && !ex.param_text}
        <div class="hint">
          {t('full.full-analysis-a.gf.noExport.prefix')}{data.valid
            ? t('full.full-analysis-a.gf.noExport.backend')
            : t('full.full-analysis-a.gf.noExport.fix')}
        </div>
      {/if}
    </div>
  {:else if job?.status !== 'running' && job?.status !== 'error'}
    <div class="hint">
      {t('full.full-analysis-a.gf.intro.before')}<code>lat,lon</code>{t(
        'full.full-analysis-a.gf.intro.afterFirstCode'
      )}<code>lat,lon,radius m</code>{t('full.full-analysis-a.gf.intro.afterSecondCode')}<code>
        fence.polygon.set
      </code>{t('full.full-analysis-a.gf.intro.afterThirdCode')}
    </div>
  {/if}

  <div class="limits">
    <b>{t('full.full-analysis-a.gf.limits.title')}</b>
    <div>
      {t('full.full-analysis-a.gf.limits.p1')}
    </div>
    <div>
      {t('full.full-analysis-a.gf.limits.p2before')}<code>fence.polygon.set</code>{t(
        'full.full-analysis-a.gf.limits.p2after'
      )}
    </div>
    <div>
      {t('full.full-analysis-a.gf.limits.p3')}
    </div>
    <div>
      {t('full.full-analysis-a.gf.limits.p4')}
    </div>
    <div>
      {t('full.full-analysis-a.gf.limits.p5')}
    </div>
  </div>
</div>

<style>
  .xv {
    flex: 1 1 auto;
    min-height: 0;
    overflow-y: auto;
    padding: 8px 10px 16px;
    color: #c9d5e1;
    font-size: 11px;
    display: flex;
    flex-direction: column;
    gap: 7px;
  }
  .logline {
    color: #8ea4b5;
    line-height: 1.6;
    padding: 5px 7px;
    background: #0a1219;
    border: 1px solid #14222d;
    border-radius: 4px;
    word-break: break-all;
  }
  .logline b {
    color: #c9d5e1;
    font-weight: 600;
  }
  code {
    color: #9fd0ff;
    background: #0a1219;
    border: 1px solid #1b2a36;
    border-radius: 3px;
    padding: 0 4px;
    font-size: 10px;
  }
  .panel {
    min-width: 0;
    padding: 6px 8px;
    background: #0a1219;
    border: 1px solid #14222d;
    border-radius: 4px;
  }
  .inputpanel {
    display: flex;
    flex-direction: column;
    gap: 5px;
  }
  .ph {
    color: #8ea4b5;
    font-size: 10.5px;
    margin-bottom: 3px;
  }
  .fieldrow {
    display: flex;
    flex-wrap: wrap;
    gap: 6px;
  }
  .fld {
    display: flex;
    flex-direction: column;
    gap: 3px;
    min-width: 0;
  }
  .fld.grow {
    flex: 1 1 240px;
  }
  .flabel {
    color: #b8c7d6;
  }
  .flabel em {
    color: #5d7486;
    font-style: normal;
    font-size: 10px;
  }
  textarea {
    width: 100%;
    box-sizing: border-box;
    resize: vertical;
    min-height: 92px;
    color: #dbe2ee;
    background: #070d13;
    border: 1px solid #1b2a36;
    border-radius: 3px;
    padding: 4px 5px;
    font-family: ui-monospace, Consolas, monospace;
    font-size: 10.5px;
    line-height: 1.55;
  }
  textarea:focus {
    outline: none;
    border-color: #2f6fa8;
  }
  .crow {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 5px 10px;
  }
  .crow label,
  .adv label {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    color: #8ea4b5;
    white-space: nowrap;
  }
  .crow label.chk,
  .adv label.chk {
    gap: 3px;
    color: #b8c7d6;
  }
  input[type='number'] {
    width: 72px;
    font: inherit;
    font-size: 11px;
    color: #dbe2ee;
    background: #070d13;
    border: 1px solid #1b2a36;
    border-radius: 3px;
    padding: 2px 4px;
  }
  input[type='number']:disabled {
    opacity: 0.45;
  }
  input.txt {
    width: 116px;
    font: inherit;
    font-size: 11px;
    color: #dbe2ee;
    background: #070d13;
    border: 1px solid #1b2a36;
    border-radius: 3px;
    padding: 2px 4px;
  }
  input[type='checkbox'] {
    accent-color: #4aa3ff;
  }
  .adv {
    border-top: 1px solid #14222d;
    padding-top: 4px;
  }
  .adv summary {
    cursor: pointer;
    color: #9db1c2;
    padding: 2px 0;
    user-select: none;
  }
  .adv summary:hover {
    color: #e6eef7;
  }
  .adv .crow {
    padding: 4px 0 2px;
  }
  .logtrack {
    padding-top: 4px;
    border-top: 1px solid #14222d;
  }
  .runbar {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 6px;
    padding: 3px 2px 0;
  }
  .btn {
    font: inherit;
    font-size: 11px;
    color: #b8c7d6;
    background: #0a1219;
    border: 1px solid #1b2a36;
    border-radius: 4px;
    padding: 3px 9px;
    cursor: pointer;
    white-space: nowrap;
  }
  .btn:hover:not(:disabled) {
    color: #e6eef7;
    border-color: #2f6fa8;
  }
  .btn:disabled {
    opacity: 0.45;
    cursor: not-allowed;
  }
  .btn.primary {
    color: #06090d;
    background: #4aa3ff;
    border-color: #4aa3ff;
    font-weight: 600;
  }
  .btn.primary:hover:not(:disabled) {
    color: #06090d;
    background: #6bb6ff;
  }
  .btn.danger {
    color: #ffb3b3;
    border-color: #4a1212;
    background: #1a0a0a;
  }
  .prog {
    flex: 0 0 120px;
    height: 6px;
    background: #0a1219;
    border: 1px solid #1b2a36;
    border-radius: 3px;
    overflow: hidden;
  }
  .pfill {
    height: 100%;
    background: #4aa3ff;
    transition: width 0.2s;
  }
  .stage {
    color: #8ea4b5;
  }
  .ok {
    color: #35d07f;
  }
  .good {
    color: #35d07f;
  }
  .bad {
    color: #ff6b6b;
  }
  .note {
    color: #ffb020;
  }
  .dim {
    color: #5d7486;
  }
  .small {
    font-size: 10px;
    line-height: 1.6;
  }
  .hint {
    color: #8ea4b5;
    line-height: 1.7;
    padding: 6px 2px;
  }
  .errbox {
    margin: 4px 0;
    padding: 5px 7px;
    color: #ffb3b3;
    background: #1a0a0a;
    border: 1px solid #4a1212;
    border-radius: 4px;
    line-height: 1.6;
  }
  .errbox .code {
    color: #8ea4b5;
    font-size: 10px;
    margin-left: 4px;
  }
  .warnbox {
    margin: 4px 0;
    padding: 5px 7px;
    color: #e3c98e;
    background: #1a1307;
    border: 1px solid #38290f;
    border-radius: 4px;
    line-height: 1.6;
  }
  .warnline {
    color: #e3c98e;
    line-height: 1.6;
    margin-top: 3px;
  }
  .resulthead {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 5px 8px;
    margin-bottom: 3px;
  }
  .badge {
    font-size: 10px;
    border-radius: 3px;
    padding: 1px 6px;
    border: 1px solid #1b2a36;
  }
  .badge.okb {
    color: #35d07f;
    background: #06180f;
    border-color: #12512f;
  }
  .badge.errb {
    color: #ff6b6b;
    background: #1a0a0a;
    border-color: #4a1212;
  }
  .cards {
    display: flex;
    flex-wrap: wrap;
    gap: 5px;
    margin-bottom: 5px;
  }
  .card {
    flex: 1 1 130px;
    min-width: 120px;
    padding: 4px 7px;
    background: #0a1219;
    border: 1px solid #14222d;
    border-radius: 4px;
    display: flex;
    flex-direction: column;
    gap: 2px;
  }
  .cl {
    color: #5d7486;
    font-size: 10px;
  }
  .cv {
    color: #e6eef7;
    font-size: 13px;
    font-weight: 600;
    line-height: 1.4;
  }
  .cv.sm {
    font-size: 11.5px;
    font-family: ui-monospace, Consolas, monospace;
    word-break: break-all;
  }
  .cv i {
    font-style: normal;
    font-weight: 400;
    font-size: 9px;
    color: #5d7486;
  }
  .summary {
    display: flex;
    flex-wrap: wrap;
    gap: 3px 12px;
    color: #8ea4b5;
    line-height: 1.6;
    margin-bottom: 5px;
  }
  .summary b {
    color: #c9d5e1;
    font-weight: 600;
  }
  .summary em {
    color: #5d7486;
    font-style: normal;
    font-size: 10px;
  }
  .tscroll {
    overflow-x: auto;
  }
  .tbl {
    width: 100%;
    border-collapse: collapse;
    font-size: 10.5px;
  }
  .tbl th {
    text-align: left;
    color: #5d7486;
    font-weight: 400;
    padding: 1px 6px 2px 0;
    border-bottom: 1px solid #14222d;
    white-space: nowrap;
  }
  .tbl td {
    padding: 2px 6px 2px 0;
    border-bottom: 1px solid #0f1c27;
    color: #9db1c2;
    vertical-align: top;
  }
  .tbl tr.bad td {
    color: #ffb3b3;
  }
  .tbl td.good {
    color: #35d07f;
  }
  .tbl td.bad {
    color: #ff6b6b;
  }
  .tbl td.mono {
    color: #b8c7d6;
    font-family: ui-monospace, Consolas, monospace;
  }
  .tbl td.new {
    color: #35d07f;
    font-weight: 600;
  }
  .tbl tr.changed td {
    background: #0d1a24;
  }
  .two {
    display: grid;
    grid-template-columns: minmax(0, 1fr) minmax(0, 1.1fr);
    gap: 8px;
    align-items: start;
  }
  @media (max-width: 560px) {
    .two {
      grid-template-columns: 1fr;
    }
  }
  .mapwrap {
    background: #071018;
    border: 1px solid #14222d;
    border-radius: 4px;
    padding: 4px;
  }
  .mapwrap svg {
    display: block;
    width: 100%;
    height: 230px;
  }
  .shape {
    stroke-width: 1.6;
    vector-effect: non-scaling-stroke;
  }
  .shape.inclusion {
    fill: rgba(74, 163, 255, 0.16);
    stroke: #4aa3ff;
  }
  .shape.exclusion {
    fill: rgba(255, 107, 107, 0.12);
    stroke: #ff6b6b;
    stroke-dasharray: 4 3;
  }
  .rp {
    fill: #35d07f;
    stroke: #06180f;
    stroke-width: 1.5;
    vector-effect: non-scaling-stroke;
  }
  .legendrow {
    display: flex;
    flex-wrap: wrap;
    gap: 4px 12px;
    color: #8ea4b5;
    font-size: 10px;
    margin-top: 4px;
  }
  .legendrow span {
    display: inline-flex;
    align-items: center;
    gap: 4px;
  }
  .sw {
    display: inline-block;
    width: 12px;
    height: 8px;
    border-radius: 2px;
    border: 1px solid #4aa3ff;
  }
  .sw.inc {
    background: rgba(74, 163, 255, 0.2);
  }
  .sw.exc {
    border-color: #ff6b6b;
    background: rgba(255, 107, 107, 0.16);
    border-style: dashed;
  }
  .sw.rpdot {
    width: 7px;
    height: 7px;
    border-radius: 50%;
    border-color: #06180f;
    background: #35d07f;
  }
  .raw {
    margin: 0;
    max-height: 180px;
    overflow: auto;
    color: #b8c7d6;
    font-size: 10.5px;
    line-height: 1.55;
    white-space: pre-wrap;
    word-break: break-word;
    font-family: ui-monospace, Consolas, monospace;
    background: #070d13;
    border: 1px solid #101a24;
    border-radius: 3px;
    padding: 4px 5px;
  }
  .raw.param {
    max-height: 80px;
  }
  .acts {
    display: flex;
    flex-wrap: wrap;
    gap: 4px;
    margin-top: 5px;
  }
  .applybox {
    margin-top: 6px;
    padding: 6px 8px;
    border: 1px solid #5c451b;
    background: #12100a;
    border-radius: 4px;
    line-height: 1.65;
  }
  .applybox .prog {
    margin: 3px 0;
  }
  .limits {
    margin-top: 2px;
    padding: 6px 8px;
    background: #080d13;
    border: 1px dashed #1b2a36;
    border-radius: 4px;
    color: #8ea4b5;
    line-height: 1.65;
    font-size: 10px;
  }
  .limits b {
    color: #c9d5e1;
    font-size: 10.5px;
  }
</style>
