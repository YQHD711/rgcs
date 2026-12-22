import type { PidItem } from './pid';

export const pidReview = $state<{
  pending?: { source: string; layer?: string; items: PidItem[] };
  focus?: { layer: string; names: string[]; px4: boolean };
  rollback?: { session: number; px4: boolean; items: PidItem[] };
}>({});
