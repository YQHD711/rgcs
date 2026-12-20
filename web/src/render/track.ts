const TRACK_CAPACITY = 4096;

/** 环形缓冲：只存 WGS84，绘制时再投影（providers 切换后历史轨迹仍然正确） */
export class TrackRing {
  readonly lat = new Float64Array(TRACK_CAPACITY);
  readonly lon = new Float64Array(TRACK_CAPACITY);
  readonly x = new Float64Array(TRACK_CAPACITY);
  readonly y = new Float64Array(TRACK_CAPACITY);
  head = 0;
  count = 0;

  moved(lat: number, lon: number): boolean {
    if (!this.count) return true;
    const i = this.indexAt(this.count - 1);
    const north = (lat - this.lat[i]!) * 111320;
    const east = (lon - this.lon[i]!) * 111320 * Math.cos((lat * Math.PI) / 180);
    return north * north + east * east >= 0.25 * 0.25;
  }

  push(lat: number, lon: number): void {
    this.x[this.head] = NaN;
    this.lat[this.head] = lat;
    this.lon[this.head] = lon;
    this.head = (this.head + 1) % TRACK_CAPACITY;
    if (this.count < TRACK_CAPACITY) this.count++;
  }

  /** 第 i 个点（0 = 最旧）的索引 */
  indexAt(i: number): number {
    return (this.head - this.count + i + TRACK_CAPACITY) % TRACK_CAPACITY;
  }

  clear(): void {
    this.head = 0;
    this.count = 0;
  }
}
