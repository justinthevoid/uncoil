// Per-device lighting on the Lighting page, as a simple Studio: a whole-desk base layer, then zones on top,
// each covering some devices or some picked lights, fully opaque. A desk with no zones is a plain effect.
// Selection is purely ephemeral: zone layers are created or updated only when an effect or setting is edited.
import type { Config, LayerEffect, Mask, StudioLayer } from './types';
import { MAX_STUDIO_LAYERS } from './scenes';

/** What the Lighting page is editing. */
export type Target = { kind: 'desk' } | { kind: 'devices'; ids: string[] } | { kind: 'lights' };

export type SharedEffect = { mixed: false; effect: LayerEffect } | { mixed: true; effects: LayerEffect[] };

const zoneMask = (m: Mask) => m.kind === 'devices' || m.kind === 'lights' || m.kind === 'keys';
const isLightsMask = (m: Mask) => m.kind === 'lights' || m.kind === 'keys';
const sameIds = (a: string[], b: string[]) => a.length === b.length && a.every((x) => b.includes(x));

function deepEqual(a: unknown, b: unknown): boolean {
	if (Object.is(a, b)) return true;
	if (a === null || b === null || typeof a !== 'object' || typeof b !== 'object') return false;
	if (Array.isArray(a) || Array.isArray(b)) {
		if (!Array.isArray(a) || !Array.isArray(b) || a.length !== b.length) return false;
		return a.every((v, i) => deepEqual(v, b[i]));
	}
	const oa = a as Record<string, unknown>;
	const ob = b as Record<string, unknown>;
	const ka = Object.keys(oa).filter((k) => oa[k] !== undefined);
	const kb = Object.keys(ob).filter((k) => ob[k] !== undefined);
	if (ka.length !== kb.length) return false;
	return ka.every((k) => Object.prototype.hasOwnProperty.call(ob, k) && deepEqual(oa[k], ob[k]));
}

/** Value-equal comparison of two layer effects, ignoring key order and undefined properties. */
export const effectsEqual = (a: LayerEffect, b: LayerEffect): boolean =>
	deepEqual($state.snapshot(a), $state.snapshot(b));

/** A plain effect, or a Studio the Lighting page can show as zones (overlapping or multi-lights compositions belong to Studio). */
export function zonable(config: Config): boolean {
	const e = config.effect;
	if (e.kind !== 'studio') return true;
	const [base, ...rest] = e.layers;
	const plain = (l: StudioLayer) => l.enabled && l.opacity >= 1;
	if (!base || base.mask.kind !== 'all' || !plain(base)) return false;
	if (!rest.every((l) => plain(l) && zoneMask(l.mask))) return false;
	if (rest.filter((l) => isLightsMask(l.mask)).length > 1) return false;
	const seen = new Set<string>();
	let seenLights = false;
	for (const l of rest) {
		if (isLightsMask(l.mask)) {
			seenLights = true;
			continue;
		}
		if (l.mask.kind !== 'devices') continue;
		if (seenLights) return false;
		for (const id of l.mask.ids) {
			if (seen.has(id)) return false;
			seen.add(id);
		}
	}
	return true;
}

/** The whole-desk effect. */
export const baseOf = (config: Config): LayerEffect => (config.effect.kind === 'studio' ? config.effect.layers[0].effect : config.effect);

/** The zone layers, top last. */
export const zonesOf = (config: Config): StudioLayer[] => (config.effect.kind === 'studio' ? config.effect.layers.slice(1) : []);

/** The zone layer for a target (not the desk), if there is one. */
export function zoneFor(config: Config, t: Target): StudioLayer | undefined {
	if (t.kind === 'desk') return undefined;
	return zonesOf(config).find((l) => (t.kind === 'lights' ? isLightsMask(l.mask) : l.mask.kind === 'devices' && sameIds(l.mask.ids, t.ids)));
}

/** The effect a device shows: its own zone's, else the desk's. */
export function effectOn(config: Config, id: string): LayerEffect {
	const own = zonesOf(config).findLast((l) => l.mask.kind === 'devices' && l.mask.ids.includes(id));
	return own?.effect ?? baseOf(config);
}

/** True when the given device is covered by an explicit device zone layer. */
export const hasOwnZone = (config: Config, id: string): boolean =>
	zonesOf(config).some((l) => l.mask.kind === 'devices' && l.mask.ids.includes(id));

/** True when the target has a custom zone (any device in `ids` has a zone, or a lights layer exists). */
export function hasCustomZone(config: Config, t: Target): boolean {
	if (t.kind === 'desk') return false;
	if (t.kind === 'lights') return !!zoneFor(config, t);
	return t.ids.some((id) => hasOwnZone(config, id));
}

/** Read-only summary of what effect(s) the target currently shows, without mutating `config`. */
export function sharedEffectFor(config: Config, t: Target): SharedEffect {
	if (t.kind === 'desk') return { mixed: false, effect: baseOf(config) };
	if (t.kind === 'lights') return { mixed: false, effect: zoneFor(config, t)?.effect ?? baseOf(config) };
	if (t.ids.length === 0) return { mixed: false, effect: baseOf(config) };
	const effects = t.ids.map((id) => effectOn(config, id));
	const first = effects[0];
	if (effects.slice(1).every((e) => effectsEqual(e, first))) return { mixed: false, effect: first };
	return { mixed: true, effects };
}

function stripDevicesFromLayers(layers: StudioLayer[], ids: string[], skip?: StudioLayer, name?: (id: string) => string) {
	const remove = new Set(ids);
	for (let i = layers.length - 1; i >= 1; i--) {
		const l = layers[i];
		if (l === skip || l.mask.kind !== 'devices') continue;
		const oldIds = l.mask.ids;
		const remaining = oldIds.filter((id) => !remove.has(id));
		if (remaining.length === oldIds.length) continue;
		if (remaining.length === 0) {
			layers.splice(i, 1);
			continue;
		}
		if (name && l.name === [...new Set(oldIds.map(name))].join(', ')) {
			l.name = [...new Set(remaining.map(name))].join(', ');
		}
		l.mask = { kind: 'devices', ids: remaining };
	}
}

/**
 * Materialize (or locate) the zone layer for `t` strictly at edit time.
 * Returns `null` when `t` is the whole desk. Never touches `lights`/`keys` layers when editing device zones.
 */
/** True when editing `t` can reuse an existing zone or fit within `MAX_STUDIO_LAYERS` after collapsing superseded device zones. */
export function canEnsureZone(config: Config, t: Target): boolean {
	if (t.kind === 'desk' || config.effect.kind !== 'studio' || zoneFor(config, t)) return true;
	const layers = config.effect.layers;
	if (t.kind === 'lights') return layers.length < MAX_STUDIO_LAYERS;
	const removed = layers
		.slice(1)
		.filter((l) => l.mask.kind === 'devices' && l.mask.ids.length > 0 && l.mask.ids.every((id) => t.ids.includes(id))).length;
	return layers.length - removed < MAX_STUDIO_LAYERS;
}

export function ensureZoneForEdit(config: Config, t: Target, name: (id: string) => string): StudioLayer | null {
	if (t.kind === 'desk') return null;
	if (config.effect.kind !== 'studio') {
		config.effect = {
			kind: 'studio',
			layers: [{ name: 'Whole desk', enabled: true, opacity: 1, effect: config.effect, mask: { kind: 'all' } }]
		};
	}
	const layers = config.effect.layers;
	if (t.kind === 'lights') {
		const existing = zoneFor(config, t);
		if (existing) return existing;
		if (!canEnsureZone(config, t)) return null;
		const made: StudioLayer = {
			name: 'Picked lights',
			enabled: true,
			opacity: 1,
			effect: structuredClone($state.snapshot(baseOf(config))) as LayerEffect,
			mask: { kind: 'lights', lights: [] }
		};
		layers.push(made);
		return layers[layers.length - 1];
	}
	const existing = zoneFor(config, t);
	if (existing) {
		stripDevicesFromLayers(layers, t.ids, existing, name);
		return existing;
	}
	// Capture what the first device currently displays before removing overlapping device layers.
	const from = t.ids.length > 0 ? effectOn(config, t.ids[0]) : baseOf(config);
	if (!canEnsureZone(config, t)) return null;
	stripDevicesFromLayers(layers, t.ids, undefined, name);
	const made: StudioLayer = {
		name: [...new Set(t.ids.map(name))].join(', '),
		enabled: true,
		opacity: 1,
		effect: structuredClone($state.snapshot(from)) as LayerEffect,
		mask: { kind: 'devices', ids: [...t.ids] }
	};
	// Keep any picked-lights layer above device zones.
	const firstLights = layers.findIndex((l, idx) => idx >= 1 && isLightsMask(l.mask));
	const insertAt = firstLights === -1 ? layers.length : firstLights;
	layers.splice(insertAt, 0, made);
	return layers[insertAt];
}

/**
 * The effect to edit for a target, creating its zone only when `set` is called (or immediately via
 * `ensureZoneForEdit` if callers invoke `editFor` at edit time).
 */
export function editFor(config: Config, t: Target, name: (id: string) => string): { get: () => LayerEffect; set: (e: LayerEffect) => void } {
	if (t.kind === 'desk') {
		return {
			get: () => baseOf(config),
			set: (e) => {
				if (config.effect.kind === 'studio') config.effect.layers[0].effect = e;
				else config.effect = e;
			}
		};
	}
	return {
		get: () => zoneFor(config, t)?.effect ?? (t.kind === 'devices' && t.ids.length > 0 ? effectOn(config, t.ids[0]) : baseOf(config)),
		set: (e) => {
			const l = ensureZoneForEdit(config, t, name);
			if (l) l.effect = e;
		}
	};
}

/** Give a device (or devices, or picked lights) back to the desk's effect. */
export function dropZone(config: Config, t: Target, name?: (id: string) => string) {
	if (config.effect.kind !== 'studio' || t.kind === 'desk') return;
	const layers = config.effect.layers;
	if (t.kind === 'lights') {
		const l = zoneFor(config, t);
		if (l) layers.splice(layers.indexOf(l), 1);
	} else {
		stripDevicesFromLayers(layers, t.ids, undefined, name);
	}
	tidy(config);
}

/**
 * Remove only degenerate 0-device layers (never deleting `lights`/`keys` masks or layers whose effect happens
 * to match the base). Collapse back to a plain effect only when just the whole-desk base layer remains.
 */
export function tidy(config: Config, keep?: StudioLayer) {
	if (config.effect.kind !== 'studio' || !zonable(config)) return;
	const layers = config.effect.layers;
	for (let i = layers.length - 1; i >= 1; i--) {
		const l = layers[i];
		if (l === keep) continue;
		if (l.mask.kind === 'devices' && l.mask.ids.length === 0) layers.splice(i, 1);
	}
	if (layers.length === 1 && layers[0].mask.kind === 'all') config.effect = layers[0].effect;
}

/**
 * Proxy over a `LayerEffect` that keeps Svelte 5 reads reactive while intercepting writes (including array
 * item writes like `colors[i] = ...`) so zones and undo checkpoints are created strictly when a value changes.
 */
export function createEditableEffect(
	getCurrent: () => LayerEffect | null,
	ensureTarget: () => LayerEffect | null,
	onBeforeWrite?: (prop: string) => void,
	canWrite?: () => boolean
): LayerEffect {
	let fallback: LayerEffect | null = null;
	const read = (): LayerEffect | null => {
		const cur = getCurrent();
		if (cur) fallback = cur;
		return cur ?? fallback;
	};
	return new Proxy({} as LayerEffect, {
		get(_target, prop) {
			const cur = read();
			if (!cur) return undefined;
			const value = Reflect.get(cur, prop, cur);
			if (prop === 'colors' && Array.isArray(value)) {
				return new Proxy(value, {
					get(arrTarget, arrProp) {
						const live = read();
						const liveArr = live && live.kind === cur.kind && 'colors' in live ? live.colors : arrTarget;
						const v = Reflect.get(liveArr, arrProp, liveArr);
						return typeof v === 'function' ? v.bind(liveArr) : v;
					},
					set(arrTarget, arrProp, nextVal) {
						const oldVal = Reflect.get(arrTarget, arrProp, arrTarget);
						if (deepEqual($state.snapshot(oldVal), $state.snapshot(nextVal))) return true;
						if (canWrite && !canWrite()) return true;
						onBeforeWrite?.(String(prop));
						const dest = ensureTarget();
						if (!dest || !('colors' in dest)) return true;
						return Reflect.set(dest.colors, arrProp, nextVal, dest.colors);
					}
				});
			}
			return value;
		},
		set(_target, prop, nextVal) {
			const cur = read();
			const oldVal = cur ? Reflect.get(cur, prop, cur) : undefined;
			if (deepEqual($state.snapshot(oldVal), $state.snapshot(nextVal))) return true;
			if (canWrite && !canWrite()) return true;
			onBeforeWrite?.(String(prop));
			const dest = ensureTarget();
			if (!dest) return true;
			return Reflect.set(dest, prop, nextVal, dest);
		},
		has(_target, prop) {
			const cur = read();
			return cur ? prop in cur : false;
		},
		ownKeys() {
			const cur = read();
			return cur ? Reflect.ownKeys(cur) : [];
		},
		getOwnPropertyDescriptor(_target, prop) {
			const cur = read();
			return cur ? Reflect.getOwnPropertyDescriptor(cur, prop) : undefined;
		}
	});
}

const TOKEN_NAMES: Record<string, string> = {
	blackwidow: 'BlackWidow',
	deathadder: 'DeathAdder',
	hyperspeed: 'HyperSpeed',
	tkl: 'TKL',
	rgb: 'RGB',
	led: 'LED',
	pc: 'PC',
	usb: 'USB'
};

/** Humanize a raw device id such as `razer-basilisk-v3-pro` into `Basilisk V3 Pro`. */
export function formatDeviceId(id: string): string {
	const cleaned = id.replace(/^(?:razer-|openrgb:)/i, '').trim();
	const parts = cleaned.split(/[-_]+/).filter(Boolean);
	if (parts.length === 0) return 'Unknown device';
	return parts
		.map((part) => {
			const lower = part.toLowerCase();
			if (TOKEN_NAMES[lower]) return TOKEN_NAMES[lower];
			if (/^\d+khz$/i.test(part)) return `${part.slice(0, -3)}KHz`;
			if (/^\d+k$/i.test(part)) return `${part.slice(0, -1)}K`;
			if (/^v\d+$/i.test(part)) return part.toUpperCase();
			if (part.length === 1) return part.toUpperCase();
			return part[0].toUpperCase() + part.slice(1).toLowerCase();
		})
		.join(' ');
}

/** Readable fallback label for a device id that is no longer connected. */
export const disconnectedDeviceLabel = (id: string): string => `${formatDeviceId(id)} (disconnected)`;
