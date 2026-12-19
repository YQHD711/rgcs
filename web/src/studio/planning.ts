import { createContext } from 'svelte';

import type { PlanEditor } from '../render/map';

export const [getPlanning, setPlanning] = createContext<{
  mode: PlanEditor['kind'] | null;
  mapId: string | null;
  fence?: PlanEditor;
  rally?: PlanEditor;
}>();

// 只记录本地编辑。一次拖动只在首次移动前保存，飞控同步后丢弃旧历史。
export class PointHistory<T> {
  private past: T[][] = [];
  private future: T[][] = [];

  save(points: T[]) {
    this.past.push(points.slice());
    if (this.past.length > 50) this.past.shift();
    this.future = [];
  }

  step(points: T[], redo: boolean) {
    const from = redo ? this.future : this.past;
    const to = redo ? this.past : this.future;
    const next = from.pop();
    if (next) to.push(points.slice());
    return next;
  }

  clear() {
    this.past = [];
    this.future = [];
  }
}
