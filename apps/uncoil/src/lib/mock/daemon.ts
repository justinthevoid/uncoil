// Browser-only stand-in for uncoild's control pipe, so the device pages work in `bun run dev`.
// ./daemon/*.json are the fake daemon's answers, written and checked by the `gui_mock_from_fake_answers` test in
// apps/uncoild/src/control.rs (regenerate: UNCOIL_UPDATE_MOCK=1 cargo test -p uncoild gui_mock). They are kept
// in memory here so writes, reads and resets behave like the daemon's.
import devices from './daemon/devices.json';
import capsKeyboard from './daemon/caps-keyboard.json';
import capsHuntsman from './daemon/caps-huntsman.json';
import capsMouse from './daemon/caps-mouse.json';
import kbNormal from './daemon/keymap-keyboard-normal.json';
import kbFn from './daemon/keymap-keyboard-hypershift.json';
import hmNormal from './daemon/keymap-huntsman-normal.json';
import hmFn from './daemon/keymap-huntsman-hypershift.json';
import actuationHuntsman from './daemon/actuation-huntsman.json';
import mouseNormal from './daemon/keymap-mouse-normal.json';
import mouseFn from './daemon/keymap-mouse-hypershift.json';
import profilesKeyboard from './daemon/profiles-keyboard.json';
import profilesHuntsman from './daemon/profiles-huntsman.json';
import profilesMouse from './daemon/profiles-mouse.json';
import dialState from './daemon/dial.json';
import oledState from './daemon/oled.json';
import capsDeathAdder from './daemon/caps-deathadder.json';
import deathAdderNormal from './daemon/keymap-deathadder-normal.json';
import deathAdderFn from './daemon/keymap-deathadder-hypershift.json';
import profilesDeathAdder from './daemon/profiles-deathadder.json';
import perfMouse from './daemon/performance-mouse.json';
import perfDeathAdder from './daemon/performance-deathadder.json';
import powerMouse from './daemon/power-mouse.json';
import powerDeathAdder from './daemon/power-deathadder.json';
import scrollMouse from './daemon/scroll-mouse.json';
import infoKeyboard from './daemon/info-keyboard.json';
import infoHuntsman from './daemon/info-huntsman.json';
import infoMouse from './daemon/info-mouse.json';
import infoDeathAdder from './daemon/info-deathadder.json';
import type { ActuationDump, BatteryReading, Capabilities, DeviceDetails, DeviceInfo, DialState, Dpi, Feature, FeatureCheck, KeyActuation, KeyMapping, Layer, OledState, PerformanceState, PowerState, ScrollState } from '../types';
import { describeFunction } from '../keys';
import type { DaemonFailure, ErrorCode } from '../api';

const KB = 'razer-blackwidow-v4-pro-75';
const HM = 'razer-huntsman-v3-pro-low-profile-tkl-8khz';
const MOUSE = 'razer-basilisk-v3-pro';
/** Experimental: no lighting, checks start untested. */
const DA = 'razer-deathadder-v3-pro';

const baseKeymap = {
	[KB]: { normal: structuredClone(kbNormal), hypershift: structuredClone(kbFn) },
	[HM]: { normal: structuredClone(hmNormal), hypershift: structuredClone(hmFn) },
	[MOUSE]: { normal: structuredClone(mouseNormal), hypershift: structuredClone(mouseFn) },
	[DA]: { normal: structuredClone(deathAdderNormal), hypershift: structuredClone(deathAdderFn) }
} as Record<string, Partial<Record<Layer, KeyMapping[]>>>;

const state = {
	devices: structuredClone(devices) as DeviceInfo[],
	caps: { [KB]: structuredClone(capsKeyboard), [HM]: structuredClone(capsHuntsman), [MOUSE]: structuredClone(capsMouse), [DA]: structuredClone(capsDeathAdder) } as unknown as Record<string, Capabilities>,
	keymapProfiles: new Map<string, Partial<Record<Layer, KeyMapping[]>>>(),
	actuation: { [HM]: structuredClone(actuationHuntsman) } as unknown as Record<string, ActuationDump>,
	actuationOriginal: new Map<string, { release_raw: number; press_raw: number }>(),
	performance: { [MOUSE]: structuredClone(perfMouse), [DA]: structuredClone(perfDeathAdder) } as Record<string, PerformanceState>,
	power: { [MOUSE]: structuredClone(powerMouse), [DA]: structuredClone(powerDeathAdder) } as unknown as Record<string, PowerState>,
	/** What each key held before the first write (like the daemon's journal). */
	original: new Map<string, string>(),
	profiles: { [KB]: profilesKeyboard, [HM]: profilesHuntsman, [MOUSE]: profilesMouse, [DA]: profilesDeathAdder } as Record<string, unknown>,
	dialByProfile: new Map<string, DialState>(),
	oled: structuredClone(oledState) as OledState,
	scroll: { [MOUSE]: structuredClone(scrollMouse) } as Record<string, ScrollState>,
	info: { [KB]: infoKeyboard, [HM]: infoHuntsman, [MOUSE]: infoMouse, [DA]: infoDeathAdder } as Record<string, DeviceDetails>
};

function keymapFor(dev: string, profile: number): Partial<Record<Layer, KeyMapping[]>> {
	const key = `${dev}/${profile}`;
	let entry = state.keymapProfiles.get(key);
	if (!entry) {
		entry = structuredClone(baseKeymap[dev] ?? {});
		for (const rows of Object.values(entry)) {
			if (!rows) continue;
			for (const r of rows) {
				r.profile = profile;
				r.has_original = false;
			}
		}
		state.keymapProfiles.set(key, entry);
	}
	return entry;
}

function dialFor(dev: string, profile: number): DialState {
	const key = `${dev}/${profile}`;
	let entry = state.dialByProfile.get(key);
	if (!entry) {
		entry = { ...structuredClone(dialState as DialState), profile };
		state.dialByProfile.set(key, entry);
	}
	return entry;
}

// The maintainer's board has Fn+P remapped to Print Screen (docs/PROTOCOL.md); show that, with its factory
// value as the recorded original, so Restore has something to restore.
{
	const p = keymapFor(KB, 1).hypershift?.find((k) => k.name === 'P');
	if (p) {
		state.original.set(`${KB}/1/hypershift/${p.key}`, p.function);
		p.original_function = p.function;
		p.function = 'key PRINT_SCREEN';
		p.description = 'Print screen';
		p.has_original = true;
	}
}

const sleep = (ms: number) => new Promise((r) => setTimeout(r, ms));

/** A failed call, in the shape the Tauri `daemon` command rejects with. */
const fail = (message: string, code: ErrorCode | null = null): DaemonFailure => ({ message, code, unreachable: false });

function resolve(query: string | null): string {
	if (!query) throw fail('this command needs a device');
	const q = query.toLowerCase();
	const hit = state.devices.find((d) => d.id === q || d.kind === q || d.name.toLowerCase().includes(q));
	if (!hit) throw fail(`no connected device matches \`${query}\``);
	return hit.id;
}

function needs(dev: string, feature: string) {
	const d = state.devices.find((x) => x.id === dev);
	if (!d?.features.includes(feature as never)) {
		throw fail(`${d?.name ?? dev} does not support ${feature}`, 'not_supported');
	}
}

function needWrite(args: Record<string, unknown>, dev: string) {
	const name = state.devices.find((d) => d.id === dev)?.name ?? dev;
	if (args.write !== true) throw fail(`this writes ${name}'s onboard memory; repeat with write=true (CLI: --write)`);
}

/** `?fail=keymap` (or dpi, poll_rate, power) in the dev URL makes that check fail, to see the failed state. */
const failing = () => (typeof location !== 'undefined' ? new URLSearchParams(location.search).get('fail') : null);

const DETAIL: Partial<Record<Feature, string>> = {
	keymap: 'Button 1 read back as button 3 (expected left click).',
	dpi: 'The DPI read back as 0, outside 100 to 30000.',
	poll_rate: 'The polling rate reply had an unknown code.',
	power: 'The sleep timer read back as 0 seconds.'
};

/** One read-only check, as `check.run` and a first write run it. */
function runCheck(c: FeatureCheck): FeatureCheck {
	if (c.state === 'not_needed') return c;
	if (c.feature === failing()) return { ...c, state: 'failed', detail: DETAIL[c.feature] ?? 'The reply was not what uncoil expected.' };
	return { ...c, state: 'passed', detail: null };
}

/** Like the daemon: an untested check runs on the first write that needs it; a failed one refuses the write. */
function gate(dev: string, feature: Feature) {
	const caps = state.caps[dev];
	const i = caps?.checks?.findIndex((x) => x.feature === feature) ?? -1;
	if (i < 0) return;
	if (caps.checks[i].state === 'untested') caps.checks[i] = runCheck(caps.checks[i]);
	const c = caps.checks[i];
	if (c.state === 'failed') {
		const name = state.devices.find((d) => d.id === dev)?.name ?? dev;
		throw fail(`uncoil couldn't confirm ${name} answers the way it expects, so it won't change its ${feature} settings (${c.detail}).`, 'check_failed');
	}
}

const write = <T>(before: T, after: T) => ({ before, after, verified: true, unchanged: JSON.stringify(before) === JSON.stringify(after) });

function findKey(dev: string, profile: number, layer: Layer, key: string): KeyMapping {
	const rows = keymapFor(dev, profile)[layer];
	if (!rows) throw fail(`this device has no ${layer} layer`);
	const k = key.startsWith('#') ? rows.find((r) => r.key === Number(key.slice(1))) : rows.find((r) => r.name === key.toUpperCase());
	if (!k) throw fail(`no key \`${key}\``);
	return k;
}

export function clearMockHwEffects() {
	for (const d of state.devices) d.hw_effect = null;
}

export function mockBatteryReadings(): BatteryReading[] {
	const now = Math.floor(Date.now() / 1000);
	const list: BatteryReading[] = [];
	for (const d of state.devices) {
		const p = state.power[d.id];
		if (!p) continue;
		list.push({
			id: d.id,
			name: d.name,
			battery_pct: p.battery_pct,
			charging: p.charging,
			updated_unix: now
		});
	}
	list.sort((a, b) => a.name.localeCompare(b.name) || a.id.localeCompare(b.id));
	return list;
}

export async function mockDaemon(cmd: string, device: string | null, args: Record<string, unknown> = {}): Promise<unknown> {
	await sleep(120 + Math.random() * 120);
	const layer = ((args.layer as string) === 'fn' ? 'hypershift' : (args.layer as Layer)) ?? 'normal';
	const profile = Number(args.profile ?? 1);
	switch (cmd) {
		case 'devices':
			return structuredClone(state.devices);
		case 'capabilities':
			return structuredClone(state.caps[resolve(device)]);
		case 'keymap.dump': {
			const dev = resolve(device);
			needs(dev, 'keymap');
			const rows = keymapFor(dev, profile)[layer];
			if (!rows) throw fail(`this device has no ${layer} layer`);
			return structuredClone(rows);
		}
		case 'keymap.get': {
			const dev = resolve(device);
			return structuredClone(findKey(dev, profile, layer, args.key as string));
		}
		case 'keymap.set':
		case 'keymap.reset': {
			const dev = resolve(device);
			needs(dev, 'keymap');
			needWrite(args, dev);
			gate(dev, 'keymap');
			const k = findKey(dev, profile, layer, args.key as string);
			const id = `${dev}/${profile}/${layer}/${k.key}`;
			const before = structuredClone(k);
			const target =
				cmd === 'keymap.set'
					? (args.function as string)
					: (state.original.get(id) ?? (layer === 'normal' ? k.default_function : null) ?? null);
			if (!target) throw fail(`no recorded original for ${k.name} on the ${layer} layer`);
			// Left-click guard (every mouse): never leave the normal layer without a button that left-clicks.
			const isMouse = state.devices.find((d) => d.id === dev)?.kind === 'mouse';
			if (isMouse && layer === 'normal' && target !== 'button 1' && !keymapFor(dev, profile).normal!.some((r) => r.key !== k.key && r.function === 'button 1')) {
				throw fail('This would leave no button that left-clicks. Map another button to left click first.', 'left_click_guard');
			}
			if (target === k.function) return { before, after: before, verified: true, unchanged: true };
			if (!state.original.has(id)) state.original.set(id, k.function);
			k.function = target;
			k.description = describeFunction(target, dev);
			k.has_original = state.original.has(id);
			k.original_function = state.original.get(id) ?? null;
			return { before, after: structuredClone(k), verified: true, unchanged: false };
		}
		case 'profile.list':
			return structuredClone(state.profiles[resolve(device)]);
		case 'dial.get': {
			const dev = resolve(device);
			needs(dev, 'dial');
			return structuredClone(dialFor(dev, profile));
		}
		case 'dial.set': {
			const dev = resolve(device);
			needWrite(args, dev);
			const d = dialFor(dev, profile);
			const before = structuredClone(d);
			if (before.mode === args.mode) return { before, after: before, verified: true, unchanged: true };
			const modes = state.caps[KB].dial_modes;
			const next: DialState = { ...d, mode: args.mode as string, mode_id: modes.indexOf(args.mode as string) };
			state.dialByProfile.set(`${dev}/${profile}`, next);
			return { before, after: structuredClone(next), verified: true, unchanged: false };
		}
		case 'oled.get':
			needs(resolve(device), 'oled');
			return structuredClone(state.oled);
		case 'oled.set': {
			const dev = resolve(device);
			needWrite(args, dev);
			const before = state.oled.brightness;
			const after = Math.min(100, Number(args.brightness));
			state.oled.brightness = after;
			return { before, after, verified: true, unchanged: before === after };
		}
		case 'effect.hw': {
			const dev = resolve(device);
			const d = state.devices.find((x) => x.id === dev)!;
			d.hw_effect = args.effect as string;
			return { effect: d.hw_effect, storage: (args.storage as string) ?? 'session' };
		}
		case 'effect.software': {
			const dev = resolve(device);
			needs(dev, 'lighting');
			const d = state.devices.find((x) => x.id === dev)!;
			d.hw_effect = null;
			return { effect: null, storage: 'session' };
		}
		case 'check.run': {
			const dev = resolve(device);
			const caps = state.caps[dev];
			caps.checks = caps.checks.map(runCheck);
			await sleep(500);
			return structuredClone(caps.checks);
		}
		case 'performance.get': {
			const dev = resolve(device);
			if (!state.performance[dev]) throw fail(`${dev} does not support dpi or poll_rate`, 'not_supported');
			return structuredClone(state.performance[dev]);
		}
		case 'performance.set': {
			const dev = resolve(device);
			const p = state.performance[dev];
			if (!p) throw fail(`${dev} does not support dpi or poll_rate`, 'not_supported');
			const inRange = (d: Dpi) => d.x >= p.dpi_min! && d.x <= p.dpi_max! && d.y >= p.dpi_min! && d.y <= p.dpi_max!;
			if (args.stages === undefined && args.poll_hz === undefined) {
				const isVarstore = state.caps[dev]?.dpi_storage === 'varstore';
				if (isVarstore) needWrite(args, dev);
				gate(dev, 'dpi');
				const before = structuredClone(p);
				const dpi = args.dpi as Dpi;
				if (!dpi || !inRange(dpi)) throw fail(`DPI must be between ${p.dpi_min} and ${p.dpi_max}`);
				p.dpi = { x: Math.round(dpi.x), y: Math.round(dpi.y) };
				return isVarstore ? write(before, structuredClone(p)) : structuredClone(p);
			}
			needWrite(args, dev);
			const before = structuredClone(p);
			if (args.stages !== undefined) {
				gate(dev, 'dpi');
				const st = args.stages as { active: number; list: Dpi[] };
				if (!st.list.length || st.list.length > p.stages_max) throw fail(`Between 1 and ${p.stages_max} DPI stages, please.`);
				if (!st.list.every(inRange)) throw fail(`Every stage must be between ${p.dpi_min} and ${p.dpi_max} DPI.`);
				const active = Math.min(Math.max(1, st.active), st.list.length);
				p.stages = { active, list: st.list.map((d) => ({ x: Math.round(d.x), y: Math.round(d.y) })) };
				p.dpi = { ...p.stages.list[active - 1] };
			}
			if (args.poll_hz !== undefined) {
				gate(dev, 'poll_rate');
				if (!p.poll_rates.includes(args.poll_hz as number)) throw fail(`The polling rate must be one of ${p.poll_rates.join(', ')} Hz.`);
				p.poll_hz = args.poll_hz as number;
			}
			return write(before, structuredClone(p));
		}
		case 'power.get': {
			const dev = resolve(device);
			needs(dev, 'power');
			return structuredClone(state.power[dev]);
		}
		case 'power.set': {
			const dev = resolve(device);
			needs(dev, 'power');
			needWrite(args, dev);
			gate(dev, 'power');
			const p = state.power[dev];
			const before = structuredClone(p);
			if (args.idle_s !== undefined) {
				const [lo, hi] = p.idle_range!;
				const v = Number(args.idle_s);
				if (v < lo || v > hi) throw fail(`The sleep timer must be between ${lo} and ${hi} seconds.`);
				p.idle_s = v;
			}
			if (args.low_battery_pct !== undefined) {
				const [lo, hi] = p.low_battery_range!;
				const v = Number(args.low_battery_pct);
				if (v < lo || v > hi) throw fail(`The low battery warning must be between ${lo} and ${hi} %.`);
				// Stored as a fraction of 255 on the device, so it reads back rounded.
				p.low_battery_pct = Math.round((Math.round((v / 100) * 255) / 255) * 100);
			}
			return write(before, structuredClone(p));
		}
		case 'scroll.get': {
			const dev = resolve(device);
			needs(dev, 'scroll');
			return structuredClone(state.scroll[dev]);
		}
		case 'scroll.set': {
			const dev = resolve(device);
			needs(dev, 'scroll');
			needWrite(args, dev);
			gate(dev, 'scroll');
			const sc = state.scroll[dev];
			const before = structuredClone(sc);
			if (args.mode !== undefined) {
				if (sc.mode === null) throw fail('This mouse has no scroll mode switch.', 'not_supported');
				if (args.mode !== 'tactile' && args.mode !== 'free_spin') throw fail('The scroll mode is tactile or free_spin.');
				sc.mode = args.mode;
			}
			for (const k of ['acceleration', 'smart_reel'] as const) {
				if (args[k] === undefined) continue;
				if (sc[k] === null) throw fail(`This mouse has no ${k.replace('_', ' ')} setting.`, 'not_supported');
				sc[k] = args[k] === true;
			}
			return write(before, structuredClone(sc));
		}
		case 'actuation.dump': {
			const dev = resolve(device);
			needs(dev, 'actuation');
			const d = state.actuation[dev];
			const profile = Number(args.profile ?? d.profile);
			const keys = d.keys.map((k) => {
				const orig = state.actuationOriginal.get(`${dev}/${profile}/${k.key}`);
				return { ...k, profile, has_original: !!orig, original_press_tenths: orig ? Math.round(orig.press_raw / 1638) : null };
			});
			return structuredClone({ ...d, profile, keys });
		}
		case 'actuation.get': {
			const dev = resolve(device);
			needs(dev, 'actuation');
			const d = state.actuation[dev];
			const q = String(args.key ?? '');
			const k = q.startsWith('#') ? d.keys.find((x) => x.key === Number(q.slice(1))) : d.keys.find((x) => x.name === q.toUpperCase());
			if (!k) throw fail(`no actuation key \`${q}\``);
			return structuredClone(k);
		}
		case 'actuation.set':
		case 'actuation.reset': {
			const dev = resolve(device);
			needs(dev, 'actuation');
			needWrite(args, dev);
			gate(dev, 'actuation');
			const d = state.actuation[dev];
			const profile = Number(args.profile ?? d.profile);
			const all = args.all === true;
			const wanted = Array.isArray(args.keys) ? (args.keys as string[]) : [];
			const targets: KeyActuation[] = all
				? d.keys
				: d.keys.filter((k) => wanted.some((q) => (q.startsWith('#') ? k.key === Number(q.slice(1)) : k.name === q.toUpperCase())));
			const before = structuredClone(targets);
			const applied: number[] = [];
			const unchanged: number[] = [];
			const skipped: number[] = [];
			for (const k of targets) {
				const key = `${dev}/${profile}/${k.key}`;
				if (cmd === 'actuation.set') {
					const t = Number(args.tenths);
					const press_raw = t * 1638;
					const delta = Math.max(0, k.threshold.press_raw - k.threshold.release_raw);
					const useDelta = delta === 0 || delta >= press_raw ? 256 : delta;
					const release_raw = press_raw - useDelta;
					if (k.threshold.press_raw === press_raw && k.threshold.release_raw === release_raw) {
						unchanged.push(k.key);
						continue;
					}
					if (!state.actuationOriginal.has(key)) state.actuationOriginal.set(key, { ...k.threshold });
					k.threshold = { release_raw, press_raw };
					k.press_tenths = t;
					k.release_tenths = Math.round(release_raw / 1638);
					k.has_original = true;
					k.original_press_tenths = Math.round(state.actuationOriginal.get(key)!.press_raw / 1638);
					applied.push(k.key);
				} else {
					const orig = state.actuationOriginal.get(key);
					if (!orig) {
						skipped.push(k.key);
						continue;
					}
					if (k.threshold.press_raw === orig.press_raw && k.threshold.release_raw === orig.release_raw) {
						unchanged.push(k.key);
						continue;
					}
					k.threshold = { ...orig };
					k.press_tenths = Math.round(orig.press_raw / 1638);
					k.release_tenths = Math.round(orig.release_raw / 1638);
					applied.push(k.key);
				}
			}
			return {
				profile,
				before,
				after: structuredClone(targets),
				applied_keys: applied,
				unchanged_keys: unchanged,
				skipped_keys: skipped,
				unknown_keys: [],
				verified: true,
				unchanged: applied.length === 0,
				partial_error: null
			};
		}
		case 'info.get':
			return structuredClone(state.info[resolve(device)] ?? { firmware: null, layout: null, layout_code: null, variant: null });
		default:
			throw fail(`mock daemon: unknown command ${cmd}`);
	}
}
