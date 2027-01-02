// Saved looks as the app edits them: named copies of the desk's lighting in the config (`Config.looks`,
// uncoil_core::look). These helpers change a config in place (it is Svelte state); saving it is automatic.
import { effectInfo } from './effects';
import type { Config, Look, LookLighting } from './types';

export const MAX_NAME = 60;

/** What the Looks page shows, kept while you visit other pages (change the lighting, come back, save it). */
export const looksPage = $state({
	/** The look whose details are open, by name. */
	open: null as string | null,
	/** The last change, which can be taken back. */
	undo: null as { text: string; before: LookLighting & { looks: Look[] } } | null
});

/** Equal values; numbers may differ by a rounding (the engine keeps them as 32-bit floats). */
function alike(a: unknown, b: unknown): boolean {
	if (typeof a === 'number' && typeof b === 'number') return Math.abs(a - b) < 1e-4;
	if (typeof a !== 'object' || typeof b !== 'object' || !a || !b) return a === b;
	const [x, y] = [a as Record<string, unknown>, b as Record<string, unknown>];
	const keys = Object.keys(x);
	return keys.length === Object.keys(y).length && keys.every((k) => k in y && alike(x[k], y[k]));
}

/** Is the desk's lighting this look, unchanged? */
export const shows = (c: Config, l: LookLighting) => alike(c.effect, l.effect) && alike(c.brightness, l.brightness) && alike(c.saturation, l.saturation);

const lighting = (c: LookLighting): LookLighting => $state.snapshot({ effect: c.effect, brightness: c.brightness, saturation: c.saturation }) as LookLighting;

/** Remember how things are before a change, so it can be undone. */
function remember(c: Config, text: string) {
	looksPage.undo = { text, before: { ...lighting(c), looks: $state.snapshot(c.looks ?? []) as Look[] } };
}

export function undo(c: Config) {
	const u = looksPage.undo;
	if (!u) return;
	const { looks, ...light } = $state.snapshot(u.before) as LookLighting & { looks: Look[] };
	Object.assign(c, light);
	c.looks = looks;
	looksPage.undo = null;
	if (!looks.some((l) => l.name === looksPage.open)) looksPage.open = null;
}

/** Put a look on the desk. Lighting that was not saved as a look can be brought back. */
export function applyLook(c: Config, l: Look) {
	looksPage.open = l.name;
	if (shows(c, l)) return;
	if ((c.looks ?? []).some((x) => shows(c, x))) looksPage.undo = null;
	else remember(c, `Switched to ${l.name}. The lighting you had wasn't saved as a look.`);
	Object.assign(c, lighting(l));
}

const sameName = (a: string, b: string) => a.trim().toLowerCase() === b.trim().toLowerCase();

/** Find an existing look by name (ignoring case and outer spaces). */
export const findLook = (c: Config, name: string): Look | undefined => (c.looks ?? []).find((l) => sameName(l.name, name));

/** A name no other look has: "Fire", then "Fire 2", … */
export function freeName(c: Config, wanted: string, self?: Look): string {
	const base = wanted.trim().slice(0, MAX_NAME).trim() || 'Look';
	const taken = (n: string) => (c.looks ?? []).some((l) => l !== self && sameName(l.name, n));
	let name = base;
	for (let i = 2; taken(name); i++) name = `${base.slice(0, MAX_NAME - 4).trim()} ${i}`;
	return name;
}

/** What a look is, in a few words: its effect, or how many layers. */
export function describe(l: LookLighting): string {
	if (l.effect.kind !== 'studio') return effectInfo(l.effect.kind)?.label ?? l.effect.kind;
	const n = l.effect.layers.length;
	return `${n} ${n === 1 ? 'layer' : 'layers'}`;
}

function add(c: Config, l: Look) {
	c.looks = [...(c.looks ?? []), l];
	looksPage.open = l.name;
	looksPage.undo = null;
}

/** Save the desk's lighting as a new look, named after its effect until you name it. */
export function saveLook(c: Config) {
	const base = c.effect.kind === 'studio' ? (c.effect.layers[0]?.effect.kind ?? 'off') : c.effect.kind;
	add(c, { name: freeName(c, effectInfo(base)?.label ?? 'Look'), ...lighting(c) });
}

/** Add a look from a file, optionally under a chosen name. It isn't used until you choose it. */
export function importLook(c: Config, l: Look, wantedName = l.name): string {
	const name = freeName(c, wantedName);
	add(c, { ...l, name });
	return name;
}

/** Replace an existing look's lighting with one from a file, keeping its name and program rules. */
export function replaceLookFromFile(c: Config, existing: Look, incoming: Look) {
	remember(c, `Replaced ${existing.name} from a file.`);
	Object.assign(existing, lighting(incoming));
	looksPage.open = existing.name;
}

/** Make a look what the desk shows now. */
export function replaceLook(c: Config, l: Look) {
	remember(c, `${l.name} is now the lighting on your desk.`);
	Object.assign(l, lighting(c));
}

export function deleteLook(c: Config, l: Look) {
	remember(c, `Deleted ${l.name}.`);
	c.looks = (c.looks ?? []).filter((x) => x !== l);
	looksPage.open = null;
}

export function renameLook(c: Config, l: Look, wanted: string) {
	if (!wanted.trim()) return;
	l.name = freeName(c, wanted, l);
	looksPage.open = l.name;
	looksPage.undo = null;
}

/** A program as the engine compares it: the file name in lower case, without its folder and ".exe". */
const programKey = (p: string) => (p.split(/[\\/]/).at(-1) ?? '').trim().toLowerCase().replace(/\.exe$/, '');

/** Switch to a look for a program. A program has one look, so it leaves any other. */
export function addProgram(c: Config, l: Look, program: string) {
	const key = programKey(program);
	if (!key) return;
	for (const x of c.looks ?? []) if (x.programs) x.programs = x.programs.filter((p) => programKey(p) !== key);
	const file = (program.split(/[\\/]/).at(-1) ?? '').trim();
	l.programs = [...(l.programs ?? []), /\.exe$/i.test(file) ? file : `${file}.exe`];
	looksPage.undo = null;
}

export function removeProgram(l: Look, program: string) {
	l.programs = (l.programs ?? []).filter((p) => p !== program);
	looksPage.undo = null;
}
