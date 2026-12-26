// Studio masks as the app edits them: which lights a layer covers, in words, and free selection across the
// desk. A "keys" mask (one device, from older configs) reads as the same lights as a "lights" mask.
import type { DeskDevice, Mask } from './types';

export type Light = [device: string, shape: string];

export type KeyGroupPresetId = 'wasd' | 'arrows' | 'f_row' | 'numbers' | 'letters' | 'modifiers' | 'underglow' | 'logo';

export interface KeyGroupPreset {
	id: KeyGroupPresetId;
	label: string;
}

export const KEY_GROUP_PRESETS: KeyGroupPreset[] = [
	{ id: 'wasd', label: 'WASD' },
	{ id: 'arrows', label: 'Arrows' },
	{ id: 'f_row', label: 'Function row' },
	{ id: 'numbers', label: 'Number row' },
	{ id: 'letters', label: 'Letters' },
	{ id: 'modifiers', label: 'Modifiers' },
	{ id: 'underglow', label: 'Underglow' },
	{ id: 'logo', label: 'Logo' }
];

const PC_PREFIX = 'openrgb:';
const lightKey = ([d, s]: Light) => `${d}\0${s}`;
const MODIFIER_NAMES = new Set([
	'Left Shift',
	'Right Shift',
	'Left Control',
	'Right Control',
	'Left Alt',
	'Right Alt',
	'Left Windows',
	'Right Windows',
	'Left Fn',
	'Right Fn',
	'Fn',
	'Caps Lock',
	'Tab',
	'Menu'
]);

/** The lights a picking mask covers (keys or lights); empty for whole-desk and device masks. */
export function lightsOf(m: Mask): Light[] {
	if (m.kind === 'lights') return m.lights;
	if (m.kind === 'keys') return m.shapes.map((s): Light => [m.device, s]);
	return [];
}

/** "deviceId/shape" for each picked light, for the desk preview's outlines. */
export const markedOf = (m: Mask): Set<string> => new Set(lightsOf(m).map(([d, s]) => `${d}/${s}`));

/** Toggle-paint one light: `add` decides (taken from the first light of a drag). Returns a lights mask. */
export function paint(m: Mask, light: Light, add: boolean): Mask {
	const list = lightsOf(m);
	const has = list.some(([d, s]) => d === light[0] && s === light[1]);
	if (add === has) return m.kind === 'lights' ? m : { kind: 'lights', lights: list };
	return { kind: 'lights', lights: add ? [...list, light] : list.filter(([d, s]) => !(d === light[0] && s === light[1])) };
}

/** Add or remove multiple lights without duplicates. Returns a lights mask. */
export function paintMany(m: Mask, lights: Light[], add: boolean): Mask {
	const list = lightsOf(m);
	if (lights.length === 0) return m.kind === 'lights' ? m : { kind: 'lights', lights: list };
	if (add) {
		const seen = new Set(list.map(lightKey));
		const out = [...list];
		for (const light of lights) {
			const k = lightKey(light);
			if (seen.has(k)) continue;
			seen.add(k);
			out.push([light[0], light[1]]);
		}
		return { kind: 'lights', lights: out };
	}
	const remove = new Set(lights.map(lightKey));
	return { kind: 'lights', lights: list.filter((l) => !remove.has(lightKey(l))) };
}

/** Invert picked lights against all non-OpenRGB desk shapes. Returns a lights mask. */
export function invertLights(m: Mask, desk: DeskDevice[]): Mask {
	const current = new Set(lightsOf(m).map(lightKey));
	const out: Light[] = [];
	for (const d of desk) {
		if (d.id.startsWith(PC_PREFIX)) continue;
		for (const s of d.shapes) {
			const light: Light = [d.id, s.name];
			if (!current.has(lightKey(light))) out.push(light);
		}
	}
	return { kind: 'lights', lights: out };
}

/**
 * Lights whose bounding boxes intersect the given desk-coordinate rectangle.
 * Skips `openrgb:` PC shapes and avoids selecting a single-LED mat when the drag stays strictly inside
 * its perimeter over keys or mouse LEDs sitting on top of it.
 */
export function shapesInRect(desk: DeskDevice[], rect: { x0: number; y0: number; x1: number; y1: number }): Light[] {
	const rx0 = Math.min(rect.x0, rect.x1);
	const rx1 = Math.max(rect.x0, rect.x1);
	const ry0 = Math.min(rect.y0, rect.y1);
	const ry1 = Math.max(rect.y0, rect.y1);
	const out: Light[] = [];
	for (const d of desk) {
		if (d.id.startsWith(PC_PREFIX)) continue;
		if (d.kind === 'mousemat' && d.shapes.length === 1) continue;
		for (const s of d.shapes) {
			const hw = (s.is_key ? s.w : Math.max(s.w, 0.5)) / 2;
			const hh = (s.is_key ? s.h : Math.max(s.h, 0.5)) / 2;
			if (s.x + hw >= rx0 && s.x - hw <= rx1 && s.y + hh >= ry0 && s.y - hh <= ry1) {
				out.push([d.id, s.name]);
			}
		}
	}
	for (const d of desk) {
		if (d.id.startsWith(PC_PREFIX) || d.kind !== 'mousemat' || d.shapes.length !== 1) continue;
		const hitsBox = d.x + d.w >= rx0 && d.x <= rx1 && d.y + d.h >= ry0 && d.y <= ry1;
		if (!hitsBox) continue;
		const edgePad = 0.5;
		const strictlyInside =
			rx0 > d.x + edgePad && rx1 < d.x + d.w - edgePad && ry0 > d.y + edgePad && ry1 < d.y + d.h - edgePad;
		if (out.length === 0 || !strictlyInside) {
			out.push([d.id, d.shapes[0].name]);
		}
	}
	return out;
}

/** Matching desk lights for a named quick-select preset (skipping `openrgb:` PC shapes). */
export function lightsForPreset(desk: DeskDevice[], presetId: KeyGroupPresetId): Light[] {
	const out: Light[] = [];
	for (const d of desk) {
		if (d.id.startsWith(PC_PREFIX)) continue;
		for (const s of d.shapes) {
			let match = false;
			switch (presetId) {
				case 'wasd':
					match = d.kind === 'keyboard' && s.is_key && (s.name === 'W' || s.name === 'A' || s.name === 'S' || s.name === 'D');
					break;
				case 'arrows':
					match =
						d.kind === 'keyboard' &&
						s.is_key &&
						(s.name === 'Up Arrow' ||
							s.name === 'Down Arrow' ||
							s.name === 'Left Arrow' ||
							s.name === 'Right Arrow' ||
							s.name === 'Up' ||
							s.name === 'Down' ||
							s.name === 'Left' ||
							s.name === 'Right');
					break;
				case 'f_row':
					match = d.kind === 'keyboard' && s.is_key && /^F([1-9]|1[0-9]|2[0-4])$/.test(s.name);
					break;
				case 'numbers':
					match = d.kind === 'keyboard' && s.is_key && /^[0-9]$/.test(s.name);
					break;
				case 'letters':
					match = d.kind === 'keyboard' && s.is_key && /^[A-Z]$/.test(s.name);
					break;
				case 'modifiers':
					match = d.kind === 'keyboard' && s.is_key && MODIFIER_NAMES.has(s.name);
					break;
				case 'underglow':
					match = !s.is_key && /^(LU\d+|RU\d+|WR\d+|Strip\b|Underglow\b|Edge\b|Base\b)/i.test(s.name);
					break;
				case 'logo':
					match = /^Logo$/i.test(s.name);
					break;
			}
			if (match) out.push([d.id, s.name]);
		}
	}
	return out;
}

export const hasLight = (m: Mask, light: Light) => lightsOf(m).some(([d, s]) => d === light[0] && s === light[1]);

/** What a mask covers, in plain words. */
export function coverage(m: Mask, name: (id: string) => string): string {
	if (m.kind === 'all') return 'Whole desk';
	if (m.kind === 'devices') return m.ids.length ? m.ids.map(name).join(', ') : 'No devices yet';
	const list = lightsOf(m);
	if (!list.length) return 'No lights picked yet';
	const devices = [...new Set(list.map(([d]) => d))];
	const where = devices.length > 2 ? `${devices.length} devices` : devices.map(name).join(' and ');
	return `${list.length} ${list.length === 1 ? 'light' : 'lights'} on ${where}`;
}

/** Every light of the given devices. */
export const allLightsOf = (desk: DeskDevice[], ids: string[]): Light[] =>
	desk.filter((d) => ids.includes(d.id)).flatMap((d) => d.shapes.map((s): Light => [d.id, s.name]));
