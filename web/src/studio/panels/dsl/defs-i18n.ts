/**
 * 声明式面板定义（defs/*.json）的显示层本地化。
 *
 * 这些 JSON 混合了协议/逻辑字段（id/param/key/value/type/command/cond 等）与中文显示字段
 * （title/danger/label/help/confirm/inputs[].label/...）。
 * 这里**只翻译显示字段**，逻辑字段一律原样保留；中文是源语言，英文走 zh→en 映射，缺映射回退中文。
 *
 * 映射按代理拆成两片，加载时合并：
 *   - defs-i18n-a.json：servo / relay / motor / motor-test / orientation / notify
 *   - defs-i18n-b.json：其余 defs
 *
 * 纯函数（不依赖 Svelte runes），渲染器传入当前 locale 即可响应式切换。
 */
import type { ActionInputDef, GroupDef, ItemDef, PanelDef, RequireDef } from './types';
import a from './defs-i18n-a.json' with { type: 'json' };
import b from './defs-i18n-b.json' with { type: 'json' };

/** 两片映射的合并结果（a 优先：它只覆盖自己的六个文件，正常不与 b 重叠）。 */
const EN: Record<string, string> = {
  ...(b as Record<string, string>),
  ...(a as Record<string, string>)
};

/** 显示文本：中文原样返回；英文查映射，查不到回退中文原文。 */
export function defText(zh: string, locale: string): string {
  if (locale !== 'en') return zh;
  return EN[zh] ?? zh;
}

function localizeRequire(r: RequireDef, locale: string): RequireDef {
  return { ...r, reason: defText(r.reason, locale) };
}

function localizeInput(inp: ActionInputDef, locale: string): ActionInputDef {
  const out: ActionInputDef = { ...inp, label: defText(inp.label, locale) };
  if (inp.values !== undefined) out.values = inp.values.map((v) => ({ ...v, text: defText(v.text, locale) }));
  return out;
}

function localizeItem(it: ItemDef, locale: string): ItemDef {
  const out: ItemDef = { ...it };
  if (it.metric !== undefined) out.metric = localizeItem(it.metric, locale);
  if (it.label !== undefined) out.label = defText(it.label, locale);
  if (it.help !== undefined) out.help = defText(it.help, locale);
  if (it.danger !== undefined) out.danger = defText(it.danger, locale);
  if (it.confirm !== undefined) out.confirm = defText(it.confirm, locale);
  if (it.bits !== undefined) out.bits = it.bits.map((bit) => ({ ...bit, text: defText(bit.text, locale) }));
  if (it.values !== undefined) out.values = it.values.map((v) => ({ ...v, text: defText(v.text, locale) }));
  if (it.inputs !== undefined) out.inputs = it.inputs.map((inp) => localizeInput(inp, locale));
  if (it.requires !== undefined) out.requires = it.requires.map((r) => localizeRequire(r, locale));
  if (it.conflicts !== undefined) out.conflicts = it.conflicts.map((r) => localizeRequire(r, locale));
  return out;
}

function localizeGroup(g: GroupDef, locale: string): GroupDef {
  const out: GroupDef = { ...g, title: defText(g.title, locale) };
  if (g.items !== undefined) out.items = g.items.map((it) => localizeItem(it, locale));
  return out;
}

/**
 * 返回一份显示字段已本地化的定义（新对象，不改入参）；逻辑字段原样共享/保留。
 * 面板渲染器若要逐点响应 locale 切换，可直接对单个文本调用 defText（PanelEditor 即如此）。
 */
export function localizeDef(def: PanelDef, locale: string): PanelDef {
  if (locale !== 'en') return def;
  const out: PanelDef = { ...def, title: defText(def.title, locale), danger: defText(def.danger, locale) };
  if (def.px4Title !== undefined) out.px4Title = defText(def.px4Title, locale);
  if (def.note !== undefined) out.note = defText(def.note, locale);
  if (def.px4Note !== undefined) out.px4Note = defText(def.px4Note, locale);
  if (def.vehicle !== undefined) out.vehicle = defText(def.vehicle, locale);
  if (def.groups !== undefined) out.groups = def.groups.map((g) => localizeGroup(g, locale));
  if (def.px4Groups !== undefined) out.px4Groups = def.px4Groups.map((g) => localizeGroup(g, locale));
  if (def.altGroups !== undefined) out.altGroups = def.altGroups.map((g) => localizeGroup(g, locale));
  return out;
}
