// Pure helpers for named lighting scenes: matching, id generation, export and strict import validation.
// Avoids structuredClone so callers can safely pass Svelte 5 $state proxies.
import type {
	Config,
	Effect,
	LayerEffect,
	LightingScene,
	Mask,
	MeterBackground,
	MeterOrigin,
	MeterPalette,
	Rgb,
	StudioLayer
} from './types';

export const SCENE_EXPORT_VERSION = 1;
export const MAX_SCENE_NAME_LEN = 64;
export const MAX_SCENES = 50;
export const MAX_IMPORTED_SCENES = MAX_SCENES;
export const MAX_IMPORT_BYTES = 16 * 1024 * 1024;

export const MAX_STUDIO_LAYERS = 64;
const MAX_COLOR_LIST_LEN = 32;
const MAX_ID_OR_SHAPE_LEN = 128;
const MAX_MASK_ITEMS = 512;
const PRETTY_EXPORT_LIMIT = 512 * 1024;
const FLOAT_EPS = 1e-4;
const LONE_SURROGATE = /[\uD800-\uDBFF](?![\uDC00-\uDFFF])|(?:^|[^\uD800-\uDBFF])[\uDC00-\uDFFF]/;

/** Truncate by Unicode code points so multi-byte characters/emoji are never split into lone surrogates. */
export function truncateCodePoints(s: string, max: number): string {
	return Array.from(s).slice(0, max).join('');
}

function hasLoneSurrogate(s: string): boolean {
	return LONE_SURROGATE.test(s);
}

const METER_ORIGINS: ReadonlySet<string> = new Set<MeterOrigin>(['left', 'center']);
const METER_PALETTES: ReadonlySet<string> = new Set<MeterPalette>(['meter', 'single', 'rainbow']);
const METER_BACKGROUNDS: ReadonlySet<string> = new Set<MeterBackground>(['transparent', 'off', 'color']);

/** Safe deep clone of an Effect (works on Svelte 5 $state proxies). */
export function cloneEffect<T extends Effect>(effect: T): T {
	return JSON.parse(JSON.stringify(effect)) as T;
}

function normalizeLayerEffect(effect: LayerEffect): LayerEffect {
	if (effect.kind !== 'audio_meter') return cloneEffect(effect);
	return {
		kind: 'audio_meter',
		sensitivity: effect.sensitivity,
		origin: effect.origin ?? 'left',
		palette: effect.palette ?? 'meter',
		color: effect.color ? [effect.color[0], effect.color[1], effect.color[2]] : null,
		background: effect.background ?? 'transparent',
		background_color: effect.background_color
			? [effect.background_color[0], effect.background_color[1], effect.background_color[2]]
			: null
	};
}

function normalizeEffectForCompare(effect: Effect): Effect {
	if (effect.kind !== 'studio') return normalizeLayerEffect(effect);
	return {
		kind: 'studio',
		layers: effect.layers.map((layer) => ({
			name: layer.name,
			enabled: layer.enabled,
			opacity: layer.opacity,
			effect: normalizeLayerEffect(layer.effect),
			mask: JSON.parse(JSON.stringify(layer.mask)) as Mask
		}))
	};
}

function approxEqual(a: unknown, b: unknown): boolean {
	if (typeof a === 'number' && typeof b === 'number') {
		return Number.isFinite(a) && Number.isFinite(b) && Math.abs(a - b) <= FLOAT_EPS;
	}
	if (Object.is(a, b)) return true;
	if (a === null || b === null || typeof a !== 'object' || typeof b !== 'object') return false;
	if (Array.isArray(a) || Array.isArray(b)) {
		if (!Array.isArray(a) || !Array.isArray(b) || a.length !== b.length) return false;
		return a.every((v, i) => approxEqual(v, b[i]));
	}
	const oa = a as Record<string, unknown>;
	const ob = b as Record<string, unknown>;
	const ka = Object.keys(oa).filter((k) => oa[k] !== undefined);
	const kb = Object.keys(ob).filter((k) => ob[k] !== undefined);
	if (ka.length !== kb.length) return false;
	return ka.every((k) => Object.prototype.hasOwnProperty.call(ob, k) && approxEqual(oa[k], ob[k]));
}

/** True when the scene matches the config's effect, brightness and saturation (within f32 rounding). */
export function sceneMatchesConfig(
	scene: Pick<LightingScene, 'effect' | 'brightness' | 'saturation'>,
	config: Pick<Config, 'effect' | 'brightness' | 'saturation'>
): boolean {
	if (Math.abs(clamp01(scene.brightness) - clamp01(config.brightness)) > FLOAT_EPS) return false;
	if (Math.abs(clamp01(scene.saturation) - clamp01(config.saturation)) > FLOAT_EPS) return false;
	return approxEqual(normalizeEffectForCompare(scene.effect), normalizeEffectForCompare(config.effect));
}

function shortRandomSuffix(): string {
	if (typeof crypto !== 'undefined' && typeof crypto.randomUUID === 'function') {
		return crypto.randomUUID().replace(/-/g, '').slice(0, 8);
	}
	return Math.random().toString(36).slice(2, 10).padEnd(8, '0');
}

/** Generate a unique, tray-menu-safe scene id from a human name. */
export function makeSceneId(name: string, existingIds: Iterable<string> = []): string {
	const used = new Set(existingIds);
	const slug =
		name
			.toLowerCase()
			.replace(/[^a-z0-9]+/g, '-')
			.replace(/^-+|-+$/g, '')
			.slice(0, 32)
			.replace(/-+$/g, '') || 'scene';
	let id = `${slug}-${shortRandomSuffix()}`;
	while (used.has(id)) {
		id = `${slug}-${shortRandomSuffix()}`;
	}
	return id;
}

/** Serialize scenes as a versioned JSON export document. */
export function exportScenesJson(scenes: LightingScene[]): string {
	const payload = {
		version: SCENE_EXPORT_VERSION,
		scenes: scenes.map((s) => ({
			id: s.id,
			name: s.name,
			effect: cloneEffect(s.effect),
			brightness: s.brightness,
			saturation: s.saturation,
			pinned_to_tray: Boolean(s.pinned_to_tray)
		}))
	};
	const pretty = `${JSON.stringify(payload, null, 2)}\n`;
	if (new TextEncoder().encode(pretty).length <= PRETTY_EXPORT_LIMIT) return pretty;
	return `${JSON.stringify(payload)}\n`;
}

function isPlainObject(v: unknown): v is Record<string, unknown> {
	return typeof v === 'object' && v !== null && !Array.isArray(v);
}

function clamp01(n: number): number {
	return Math.min(1, Math.max(0, n));
}

function requireFinite(value: unknown, label: string): number {
	if (typeof value !== 'number' || !Number.isFinite(value)) {
		throw new Error(`${label} must be a finite number.`);
	}
	const f = Math.fround(value);
	if (!Number.isFinite(f)) {
		throw new Error(`${label} is outside the supported numeric range.`);
	}
	return f;
}

function requirePositive(value: unknown, label: string): number {
	const n = requireFinite(value, label);
	if (n <= 0) {
		throw new Error(`${label} must be greater than zero.`);
	}
	return n;
}

function requireBoolean(value: unknown, label: string): boolean {
	if (typeof value !== 'boolean') {
		throw new Error(`${label} must be true or false.`);
	}
	return value;
}

function requireRgb(value: unknown, label: string): Rgb {
	if (!Array.isArray(value) || value.length !== 3) {
		throw new Error(`${label} must be an RGB triplet [r, g, b].`);
	}
	const out: number[] = [];
	for (let i = 0; i < 3; i++) {
		const ch = value[i];
		if (typeof ch !== 'number' || !Number.isInteger(ch) || ch < 0 || ch > 255) {
			throw new Error(`${label} values must be whole numbers from 0 to 255.`);
		}
		out.push(ch);
	}
	return [out[0], out[1], out[2]];
}

function requireOptionalRgb(value: unknown, label: string): Rgb | null {
	if (value === null || value === undefined) return null;
	return requireRgb(value, label);
}

function requireRgbList(value: unknown, label: string): Rgb[] {
	if (!Array.isArray(value)) {
		throw new Error(`${label} must be an array of RGB triplets.`);
	}
	if (value.length > MAX_COLOR_LIST_LEN) {
		throw new Error(`${label} has too many colours (maximum ${MAX_COLOR_LIST_LEN}).`);
	}
	return value.map((item, i) => requireRgb(item, `${label}[${i}]`));
}

function requireNonEmptyString(value: unknown, label: string, maxLen: number): string {
	if (typeof value !== 'string') {
		throw new Error(`${label} must be a string.`);
	}
	if (hasLoneSurrogate(value)) {
		throw new Error(`${label} contains invalid Unicode.`);
	}
	const trimmed = value.trim();
	if (!trimmed) {
		throw new Error(`${label} cannot be empty.`);
	}
	if (Array.from(trimmed).length > maxLen) {
		throw new Error(`${label} is too long (maximum ${maxLen} characters).`);
	}
	return trimmed;
}

function parseMask(raw: unknown, prefix: string, connected: Set<string>, disconnected: Set<string>): Mask {
	if (!isPlainObject(raw)) {
		throw new Error(`${prefix} mask must be an object.`);
	}
	switch (raw.kind) {
		case 'all':
			return { kind: 'all' };
		case 'devices': {
			if (!Array.isArray(raw.ids)) throw new Error(`${prefix} mask.ids must be an array.`);
			if (raw.ids.length > MAX_MASK_ITEMS) throw new Error(`${prefix} mask.ids has too many entries.`);
			const seen = new Set<string>();
			const ids: string[] = [];
			raw.ids.forEach((item, i) => {
				const id = requireNonEmptyString(item, `${prefix} mask.ids[${i}]`, MAX_ID_OR_SHAPE_LEN);
				if (seen.has(id)) return;
				seen.add(id);
				if (!connected.has(id)) disconnected.add(id);
				ids.push(id);
			});
			return { kind: 'devices', ids };
		}
		case 'keys': {
			const device = requireNonEmptyString(raw.device, `${prefix} mask.device`, MAX_ID_OR_SHAPE_LEN);
			if (!Array.isArray(raw.shapes)) throw new Error(`${prefix} mask.shapes must be an array.`);
			if (raw.shapes.length > MAX_MASK_ITEMS) throw new Error(`${prefix} mask.shapes has too many entries.`);
			const seen = new Set<string>();
			const shapes: string[] = [];
			raw.shapes.forEach((item, i) => {
				const shape = requireNonEmptyString(item, `${prefix} mask.shapes[${i}]`, MAX_ID_OR_SHAPE_LEN);
				if (seen.has(shape)) return;
				seen.add(shape);
				shapes.push(shape);
			});
			if (!connected.has(device)) disconnected.add(device);
			return { kind: 'keys', device, shapes };
		}
		case 'lights': {
			if (!Array.isArray(raw.lights)) throw new Error(`${prefix} mask.lights must be an array.`);
			if (raw.lights.length > MAX_MASK_ITEMS) throw new Error(`${prefix} mask.lights has too many entries.`);
			const seen = new Set<string>();
			const lights: [string, string][] = [];
			raw.lights.forEach((item, i) => {
				if (!Array.isArray(item) || item.length !== 2) {
					throw new Error(`${prefix} mask.lights[${i}] must be a [device, shape] pair.`);
				}
				const device = requireNonEmptyString(item[0], `${prefix} mask.lights[${i}][0]`, MAX_ID_OR_SHAPE_LEN);
				const shape = requireNonEmptyString(item[1], `${prefix} mask.lights[${i}][1]`, MAX_ID_OR_SHAPE_LEN);
				const key = `${device}\0${shape}`;
				if (seen.has(key)) return;
				seen.add(key);
				if (!connected.has(device)) disconnected.add(device);
				lights.push([device, shape]);
			});
			return { kind: 'lights', lights };
		}
		default:
			throw new Error(`${prefix} mask has unknown kind.`);
	}
}

function parseLayerEffect(raw: unknown, prefix: string): LayerEffect {
	if (!isPlainObject(raw)) {
		throw new Error(`${prefix} effect must be an object.`);
	}
	switch (raw.kind) {
		case 'wave':
			return {
				kind: 'wave',
				angle_deg: requireFinite(raw.angle_deg, `${prefix} angle_deg`),
				period_s: requirePositive(raw.period_s, `${prefix} period_s`),
				wavelength: requirePositive(raw.wavelength, `${prefix} wavelength`),
				reverse: requireBoolean(raw.reverse, `${prefix} reverse`)
			};
		case 'spectrum':
			return {
				kind: 'spectrum',
				period_s: requirePositive(raw.period_s, `${prefix} period_s`)
			};
		case 'static':
			return {
				kind: 'static',
				color: requireRgb(raw.color, `${prefix} color`)
			};
		case 'off':
			return { kind: 'off' };
		case 'breathing':
			return {
				kind: 'breathing',
				colors: requireRgbList(raw.colors, `${prefix} colors`),
				period_s: requirePositive(raw.period_s, `${prefix} period_s`)
			};
		case 'starlight':
			return {
				kind: 'starlight',
				colors: requireRgbList(raw.colors, `${prefix} colors`),
				density: clamp01(requireFinite(raw.density, `${prefix} density`)),
				twinkle_s: requirePositive(raw.twinkle_s, `${prefix} twinkle_s`)
			};
		case 'fire':
			return {
				kind: 'fire',
				speed: requirePositive(raw.speed, `${prefix} speed`),
				height: clamp01(requireFinite(raw.height, `${prefix} height`))
			};
		case 'wheel': {
			let center: [number, number] | null = null;
			if (raw.center !== null && raw.center !== undefined) {
				if (!Array.isArray(raw.center) || raw.center.length !== 2) {
					throw new Error(`${prefix} center must be null or [x, y].`);
				}
				center = [
					requireFinite(raw.center[0], `${prefix} center[0]`),
					requireFinite(raw.center[1], `${prefix} center[1]`)
				];
			}
			return {
				kind: 'wheel',
				period_s: requirePositive(raw.period_s, `${prefix} period_s`),
				reverse: requireBoolean(raw.reverse, `${prefix} reverse`),
				center
			};
		}
		case 'reactive':
			return {
				kind: 'reactive',
				color: requireOptionalRgb(raw.color, `${prefix} color`),
				fade_s: requirePositive(raw.fade_s, `${prefix} fade_s`)
			};
		case 'ripple':
			return {
				kind: 'ripple',
				color: requireOptionalRgb(raw.color, `${prefix} color`),
				speed: requirePositive(raw.speed, `${prefix} speed`),
				width: requirePositive(raw.width, `${prefix} width`),
				fade_s: requirePositive(raw.fade_s, `${prefix} fade_s`)
			};
		case 'audio_meter': {
			const origin = raw.origin === undefined ? 'left' : raw.origin;
			if (typeof origin !== 'string' || !METER_ORIGINS.has(origin)) {
				throw new Error(`${prefix} origin must be "left" or "center".`);
			}
			const palette = raw.palette === undefined ? 'meter' : raw.palette;
			if (typeof palette !== 'string' || !METER_PALETTES.has(palette)) {
				throw new Error(`${prefix} palette must be "meter", "single" or "rainbow".`);
			}
			const background = raw.background === undefined ? 'transparent' : raw.background;
			if (typeof background !== 'string' || !METER_BACKGROUNDS.has(background)) {
				throw new Error(`${prefix} background must be "transparent", "off" or "color".`);
			}
			return {
				kind: 'audio_meter',
				sensitivity: requirePositive(raw.sensitivity, `${prefix} sensitivity`),
				origin: origin as MeterOrigin,
				palette: palette as MeterPalette,
				color: requireOptionalRgb(raw.color, `${prefix} color`),
				background: background as MeterBackground,
				background_color: requireOptionalRgb(raw.background_color, `${prefix} background_color`)
			};
		}
		case 'studio':
			throw new Error(`${prefix} cannot nest a Studio effect inside a layer.`);
		default:
			throw new Error(`${prefix} uses an unknown effect kind.`);
	}
}

function parseEffect(raw: unknown, prefix: string, connected: Set<string>, disconnected: Set<string>): Effect {
	if (!isPlainObject(raw)) {
		throw new Error(`${prefix} effect must be an object.`);
	}
	if (raw.kind !== 'studio') {
		return parseLayerEffect(raw, prefix);
	}
	if (!Array.isArray(raw.layers)) {
		throw new Error(`${prefix} studio layers must be an array.`);
	}
	if (raw.layers.length > MAX_STUDIO_LAYERS) {
		throw new Error(`${prefix} has too many studio layers (maximum ${MAX_STUDIO_LAYERS}).`);
	}
	const layers: StudioLayer[] = raw.layers.map((item, i) => {
		const layerPrefix = `${prefix} layer ${i + 1}`;
		if (!isPlainObject(item)) {
			throw new Error(`${layerPrefix} must be an object.`);
		}
		if (typeof item.name !== 'string') {
			throw new Error(`${layerPrefix} name must be a string.`);
		}
		if (hasLoneSurrogate(item.name)) {
			throw new Error(`${layerPrefix} name contains invalid Unicode.`);
		}
		const name = truncateCodePoints(item.name.trim(), MAX_SCENE_NAME_LEN);
		return {
			name,
			enabled: requireBoolean(item.enabled, `${layerPrefix} enabled`),
			opacity: clamp01(requireFinite(item.opacity, `${layerPrefix} opacity`)),
			effect: parseLayerEffect(item.effect, `${layerPrefix}`),
			mask: parseMask(item.mask, layerPrefix, connected, disconnected)
		};
	});
	return { kind: 'studio', layers };
}

/**
 * Strictly validate and normalize an imported scene JSON document.
 * Strips unknown fields, clamps brightness/saturation to 0..1, assigns fresh unique IDs,
 * and collects device IDs referenced by Studio masks that are not currently connected.
 */
export function parseImportedScenes(
	raw: string,
	connectedDeskIds: Iterable<string> = [],
	existingIds: Iterable<string> = []
): { scenes: LightingScene[]; disconnectedIds: string[] } {
	if (typeof raw !== 'string') {
		throw new Error('Scene import must be JSON text.');
	}
	if (new TextEncoder().encode(raw).length > MAX_IMPORT_BYTES) {
		throw new Error('Scene file is too large (maximum 16 MB).');
	}
	let parsed: unknown;
	try {
		parsed = JSON.parse(raw);
	} catch {
		throw new Error('That file is not valid JSON.');
	}
	if (!isPlainObject(parsed)) {
		throw new Error('Scene file must contain a JSON object.');
	}
	if (parsed.version !== SCENE_EXPORT_VERSION) {
		throw new Error(`Unsupported scene file version (expected version ${SCENE_EXPORT_VERSION}).`);
	}
	if (!Array.isArray(parsed.scenes)) {
		throw new Error('Scene file must contain a scenes array.');
	}
	if (parsed.scenes.length === 0) {
		throw new Error('Scene file contains no scenes to import.');
	}
	if (parsed.scenes.length > MAX_IMPORTED_SCENES) {
		throw new Error(`Too many scenes in one file (maximum ${MAX_IMPORTED_SCENES}).`);
	}

	const connected = new Set(connectedDeskIds);
	const disconnected = new Set<string>();
	const usedIds = new Set(existingIds);

	const scenes: LightingScene[] = parsed.scenes.map((entry, i) => {
		const prefix = `Scene ${i + 1}`;
		if (!isPlainObject(entry)) {
			throw new Error(`${prefix} must be an object.`);
		}
		if (typeof entry.name !== 'string') {
			throw new Error(`${prefix} name must be a string.`);
		}
		if (hasLoneSurrogate(entry.name)) {
			throw new Error(`${prefix} name contains invalid Unicode.`);
		}
		const name = truncateCodePoints(entry.name.trim(), MAX_SCENE_NAME_LEN);
		if (!name) {
			throw new Error(`${prefix} name cannot be empty.`);
		}
		const brightness = clamp01(requireFinite(entry.brightness, `${prefix} brightness`));
		const saturation = clamp01(requireFinite(entry.saturation, `${prefix} saturation`));
		let pinned = false;
		if (entry.pinned_to_tray !== undefined) {
			pinned = requireBoolean(entry.pinned_to_tray, `${prefix} pinned_to_tray`);
		}
		const effect = parseEffect(entry.effect, `${prefix}`, connected, disconnected);
		const id = makeSceneId(name, usedIds);
		usedIds.add(id);
		return {
			id,
			name,
			effect,
			brightness,
			saturation,
			pinned_to_tray: pinned
		};
	});

	return { scenes, disconnectedIds: [...disconnected] };
}
