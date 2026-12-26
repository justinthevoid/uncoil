// Key-mapping vocabulary for the Keys screen: the spec strings uncoild understands
// (uncoil_core::features::keymap::Function::parse_spec), their human labels, and the choices the editor offers.

/** HID keyboard-page names, grouped for the picker. Mirrors `usage_name` / `USAGES` in keymap.rs. */
export const KEY_GROUPS: { label: string; keys: string[] }[] = [
	{ label: 'Letters', keys: 'ABCDEFGHIJKLMNOPQRSTUVWXYZ'.split('') },
	{ label: 'Numbers', keys: '1234567890'.split('') },
	{ label: 'Function', keys: Array.from({ length: 24 }, (_, i) => `F${i + 1}`) },
	{
		label: 'Editing and navigation',
		keys: ['ENTER', 'ESCAPE', 'BACKSPACE', 'TAB', 'SPACE', 'CAPS_LOCK', 'PRINT_SCREEN', 'SCROLL_LOCK', 'PAUSE', 'INSERT', 'HOME', 'PAGE_UP', 'DELETE', 'END', 'PAGE_DOWN', 'RIGHT', 'LEFT', 'DOWN', 'UP', 'APPLICATION']
	},
	{
		label: 'Symbols',
		keys: ['MINUS', 'EQUAL', 'LEFT_BRACKET', 'RIGHT_BRACKET', 'BACKSLASH', 'SEMICOLON', 'APOSTROPHE', 'GRAVE', 'COMMA', 'PERIOD', 'SLASH', 'NON_US_HASH', 'NON_US_BACKSLASH']
	},
	{
		label: 'Keypad',
		keys: ['NUM_LOCK', 'KP_SLASH', 'KP_ASTERISK', 'KP_MINUS', 'KP_PLUS', 'KP_ENTER', 'KP_PERIOD', 'KP_EQUAL', ...Array.from({ length: 10 }, (_, i) => `KP_${i}`)]
	},
	{ label: 'Media', keys: ['MUTE', 'VOLUME_UP', 'VOLUME_DOWN', 'POWER'] },
	{ label: 'International', keys: ['INTL_RO', 'KATAKANA_HIRAGANA', 'YEN', 'HENKAN', 'MUHENKAN', 'HANGEUL', 'HANJA'] }
];

const isMac = typeof navigator !== 'undefined' && /Mac/i.test(navigator.userAgent);

/** Modifier bits as the spec names them (`+lctrl`), in canonical bit order matching `keymap.rs`. */
export interface ModifierInfo {
	spec: string;
	side: 'left' | 'right';
	/** Compact button label for the modifier toggle grid. */
	label: string;
	/** Full descriptive option label (includes macOS Cmd/Option alongside HID name on macOS). */
	fullLabel: string;
	/** Search aliases for the picker. */
	aliases: string[];
}

export const MODIFIERS: ModifierInfo[] = [
	{ spec: 'lctrl', side: 'left', label: 'L Ctrl', fullLabel: 'Left Control', aliases: ['ctrl', 'control', 'lctrl', 'left ctrl'] },
	{ spec: 'lshift', side: 'left', label: 'L Shift', fullLabel: 'Left Shift', aliases: ['shift', 'lshift', 'left shift'] },
	{
		spec: 'lalt',
		side: 'left',
		label: isMac ? 'L Opt' : 'L Alt',
		fullLabel: isMac ? 'Left Alt (⌥ Option)' : 'Left Alt',
		aliases: ['alt', 'opt', 'option', 'lalt', 'left alt', 'left opt', 'left option']
	},
	{
		spec: 'lwin',
		side: 'left',
		label: isMac ? 'L Cmd' : 'L Win',
		fullLabel: isMac ? 'Left Windows (⌘ Command)' : 'Left Windows',
		aliases: ['win', 'windows', 'cmd', 'command', 'meta', 'super', 'lwin', 'left win', 'left cmd', 'left command']
	},
	{ spec: 'rctrl', side: 'right', label: 'R Ctrl', fullLabel: 'Right Control', aliases: ['ctrl', 'control', 'rctrl', 'right ctrl'] },
	{ spec: 'rshift', side: 'right', label: 'R Shift', fullLabel: 'Right Shift', aliases: ['shift', 'rshift', 'right shift'] },
	{
		spec: 'ralt',
		side: 'right',
		label: isMac ? 'R Opt' : 'R Alt',
		fullLabel: isMac ? 'Right Alt (⌥ Option)' : 'Right Alt',
		aliases: ['alt', 'altgr', 'opt', 'option', 'ralt', 'right alt', 'right opt', 'right option']
	},
	{
		spec: 'rwin',
		side: 'right',
		label: isMac ? 'R Cmd' : 'R Win',
		fullLabel: isMac ? 'Right Windows (⌘ Command)' : 'Right Windows',
		aliases: ['win', 'windows', 'cmd', 'command', 'meta', 'super', 'rwin', 'right win', 'right cmd', 'right command']
	}
];

const MOD_BY_SPEC = new Map(MODIFIERS.map((m) => [m.spec, m]));
const MOD_ORDER = new Map(MODIFIERS.map((m, i) => [m.spec, i]));
/** Sort and deduplicate modifier specs in canonical bit order. */
export const orderModifiers = (mods: Iterable<string>): string[] =>
	[...new Set(mods)].sort((a, b) => (MOD_ORDER.get(a) ?? 99) - (MOD_ORDER.get(b) ?? 99));

const CODE_TO_MOD: Record<string, string> = {
	ControlLeft: 'lctrl',
	ShiftLeft: 'lshift',
	AltLeft: 'lalt',
	MetaLeft: 'lwin',
	ControlRight: 'rctrl',
	ShiftRight: 'rshift',
	AltRight: 'ralt',
	MetaRight: 'rwin'
};

export const CODE_TO_USAGE: Record<string, string> = {
	Enter: 'ENTER',
	Escape: 'ESCAPE',
	Backspace: 'BACKSPACE',
	Tab: 'TAB',
	Space: 'SPACE',
	Minus: 'MINUS',
	Equal: 'EQUAL',
	BracketLeft: 'LEFT_BRACKET',
	BracketRight: 'RIGHT_BRACKET',
	Backslash: 'BACKSLASH',
	Semicolon: 'SEMICOLON',
	Quote: 'APOSTROPHE',
	Backquote: 'GRAVE',
	Comma: 'COMMA',
	Period: 'PERIOD',
	Slash: 'SLASH',
	CapsLock: 'CAPS_LOCK',
	PrintScreen: 'PRINT_SCREEN',
	ScrollLock: 'SCROLL_LOCK',
	Pause: 'PAUSE',
	Insert: 'INSERT',
	Home: 'HOME',
	PageUp: 'PAGE_UP',
	Delete: 'DELETE',
	End: 'END',
	PageDown: 'PAGE_DOWN',
	ArrowRight: 'RIGHT',
	ArrowLeft: 'LEFT',
	ArrowDown: 'DOWN',
	ArrowUp: 'UP',
	NumLock: 'NUM_LOCK',
	NumpadDivide: 'KP_SLASH',
	NumpadMultiply: 'KP_ASTERISK',
	NumpadSubtract: 'KP_MINUS',
	NumpadAdd: 'KP_PLUS',
	NumpadEnter: 'KP_ENTER',
	NumpadDecimal: 'KP_PERIOD',
	NumpadEqual: 'KP_EQUAL',
	IntlBackslash: 'NON_US_BACKSLASH',
	ContextMenu: 'APPLICATION',
	Power: 'POWER',
	AudioVolumeMute: 'MUTE',
	VolumeMute: 'MUTE',
	AudioVolumeUp: 'VOLUME_UP',
	VolumeUp: 'VOLUME_UP',
	AudioVolumeDown: 'VOLUME_DOWN',
	VolumeDown: 'VOLUME_DOWN',
	IntlRo: 'INTL_RO',
	KanaMode: 'KATAKANA_HIRAGANA',
	IntlYen: 'YEN',
	Convert: 'HENKAN',
	NonConvert: 'MUHENKAN',
	Lang1: 'HANGEUL',
	Lang2: 'HANJA'
};

/** Map a DOM `KeyboardEvent.code` for a modifier key to its spec token, or null. */
export const modifierFromCode = (code: string): string | null => CODE_TO_MOD[code] ?? null;

/** Map a DOM `KeyboardEvent.code` for a non-modifier key to a canonical HID usage name, or null. */
export function usageFromCode(code: string): string | null {
	const keyMatch = /^Key([A-Z])$/.exec(code);
	if (keyMatch) return keyMatch[1];
	const digitMatch = /^Digit([0-9])$/.exec(code);
	if (digitMatch) return digitMatch[1];
	const fnMatch = /^F([1-9]|1[0-9]|2[0-4])$/.exec(code);
	if (fnMatch) return `F${fnMatch[1]}`;
	const kpMatch = /^Numpad([0-9])$/.exec(code);
	if (kpMatch) return `KP_${kpMatch[1]}`;
	return CODE_TO_USAGE[code] ?? null;
}

/** Verified device-supported special actions offered in the Keys picker. */
export interface SpecialAction {
	spec: string;
	label: string;
	short: string;
	feature: 'dpi' | 'profiles' | 'scroll';
	mouseOnly?: boolean;
	aliases: string[];
}

export const SPECIAL_ACTIONS: SpecialAction[] = [
	{ spec: 'dpi 6', label: 'Next DPI stage', short: 'DPI+', feature: 'dpi', aliases: ['dpi', 'next dpi', 'dpi up', 'dpi stage', 'sensitivity'] },
	{ spec: 'dpi 5 1 144 1 144', label: 'DPI clutch (400 DPI)', short: 'Clutch', feature: 'dpi', aliases: ['dpi', 'clutch', 'sniper', 'slow aim', '400'] },
	{ spec: 'profile 4', label: 'Next profile', short: 'Prof', feature: 'profiles', mouseOnly: true, aliases: ['profile', 'next profile', 'cycle profile', 'switch profile'] },
	{ spec: 'shortcut 1', label: 'Scroll wheel mode', short: 'Scroll', feature: 'scroll', mouseOnly: true, aliases: ['scroll', 'scroll mode', 'wheel mode', 'free spin', 'tactile'] }
];

const normalizeSpec = (spec: string) => spec.trim().replace(/\s+/g, ' ').toLowerCase();
const SPECIAL_BY_SPEC = new Map(SPECIAL_ACTIONS.map((a) => [normalizeSpec(a.spec), a]));

/** Special actions supported by a device with the given capabilities. */
export function specialActionsFor(features: readonly string[] | undefined, isMouse: boolean): SpecialAction[] {
	if (!features?.length) return [];
	return SPECIAL_ACTIONS.filter((a) => features.includes(a.feature) && (!a.mouseOnly || isMouse));
}

const MAC_KEY_NAMES: Record<string, string> = {
	'Left Windows': 'Left Windows (⌘ Command)',
	'Right Windows': 'Right Windows (⌘ Command)',
	'Left Alt': 'Left Alt (⌥ Option)',
	'Right Alt': 'Right Alt (⌥ Option)'
};

/** Friendly key name for headings and accessible labels (shows Cmd/Option alongside HID names on macOS). */
export const friendlyKeyName = (name: string) => (isMac ? (MAC_KEY_NAMES[name] ?? name) : name);

/** Common search aliases keyed by HID usage name. */
export const KEY_ALIASES: Record<string, string[]> = {
	PRINT_SCREEN: ['prtsc', 'printscr', 'printscreen', 'screenshot'],
	ESCAPE: ['esc'],
	PAGE_UP: ['pgup', 'pageup'],
	PAGE_DOWN: ['pgdn', 'pagedown'],
	DELETE: ['del'],
	INSERT: ['ins'],
	BACKSPACE: ['bksp'],
	CAPS_LOCK: ['caps'],
	SCROLL_LOCK: ['scrlk'],
	APPLICATION: ['menu', 'context'],
	MUTE: ['vol', 'volume', 'audio'],
	VOLUME_UP: ['vol', 'vol+', 'volume', 'audio'],
	VOLUME_DOWN: ['vol', 'vol-', 'volume', 'audio']
};

/** Search aliases for an option spec string (supports `key <USAGE>`, standalone `key +<mod>`, and special actions). */
export function searchAliasesFor(spec: string): string[] {
	const special = SPECIAL_BY_SPEC.get(normalizeSpec(spec));
	if (special) return special.aliases;
	const [head, rest] = spec.trim().split(/\s+/);
	if (head !== 'key' || !rest) return [];
	if (rest.startsWith('+')) return MOD_BY_SPEC.get(rest.slice(1).toLowerCase())?.aliases ?? [];
	return KEY_ALIASES[rest.toUpperCase()] ?? [];
}

export const MOUSE_BUTTONS: { value: number; label: string }[] = [
	{ value: 1, label: 'Left click' },
	{ value: 2, label: 'Right click' },
	{ value: 3, label: 'Middle click' },
	{ value: 4, label: 'Back' },
	{ value: 5, label: 'Forward' },
	{ value: 9, label: 'Wheel up' },
	{ value: 10, label: 'Wheel down' },
	{ value: 104, label: 'Wheel tilt left' },
	{ value: 105, label: 'Wheel tilt right' }
];

/** The BlackWidow V4 Pro 75%'s Razer-only key codes. Other models use the same codes for other things. */
const BLACKWIDOW = 'razer-blackwidow-v4-pro-75';
const BW_KEYS: Record<number, string> = {
	1: 'Fn held',
	3: 'game mode',
	4: 'macro record',
	8: 'backlight up',
	9: 'backlight down',
	11: 'low power mode',
	76: 'system sleep',
	82: 'dial click',
	83: 'next',
	84: 'previous',
	85: 'play/pause',
	96: 'dial'
};

/** Keycap-sized names for the BlackWidow's Razer keys. */
const BW_CAPS: Record<number, string> = {
	1: 'Fn',
	3: 'Game',
	4: 'Macro',
	8: 'Lit +',
	9: 'Lit −',
	11: 'Eco',
	76: 'Sleep',
	82: 'Dial',
	83: 'Next',
	84: 'Prev',
	85: 'Play',
	96: 'Dial'
};

const SHORT: Record<string, string> = {
	PRINT_SCREEN: 'PrtSc',
	SCROLL_LOCK: 'ScrLk',
	PAGE_UP: 'PgUp',
	PAGE_DOWN: 'PgDn',
	BACKSPACE: 'Bksp',
	CAPS_LOCK: 'Caps',
	ESCAPE: 'Esc',
	DELETE: 'Del',
	INSERT: 'Ins',
	APPLICATION: 'Menu',
	VOLUME_UP: 'Vol+',
	VOLUME_DOWN: 'Vol−',
	LEFT_BRACKET: '[',
	RIGHT_BRACKET: ']',
	BACKSLASH: '\\',
	SEMICOLON: ';',
	APOSTROPHE: "'",
	GRAVE: '`',
	COMMA: ',',
	PERIOD: '.',
	SLASH: '/',
	MINUS: '-',
	EQUAL: '=',
	SPACE: 'Space',
	ENTER: 'Enter',
	RIGHT: '→︎',
	LEFT: '←︎',
	UP: '↑︎',
	DOWN: '↓︎'
};

/** Razer-only key codes per device id: what each does, and a keycap-sized name. Unknown devices get neither. */
const RAZER_KEYS: Record<string, Record<number, string>> = { [BLACKWIDOW]: BW_KEYS };
const RAZER_CAPS: Record<string, Record<number, string>> = { [BLACKWIDOW]: BW_CAPS };
const razerKey = (n: number, device?: string | null) => (device ? RAZER_KEYS[device]?.[n] : undefined);

const ACRONYMS = /\b(dpi|oled|usb|led|kp)\b/g;
const title = (s: string) =>
	s.toLowerCase().replace(/_/g, ' ').replace(ACRONYMS, (m) => m.toUpperCase()).replace(/^\w/, (c) => c.toUpperCase());

/** A parsed spec, as the editor's form holds it. */
export type Mapping =
	| { type: 'key'; key: string; mods: string[] }
	| { type: 'button'; button: number }
	| { type: 'special'; spec: string }
	| { type: 'off' }
	| { type: 'other'; spec: string };

export function parseSpec(spec: string): Mapping {
	const special = SPECIAL_BY_SPEC.get(normalizeSpec(spec));
	if (special) return { type: 'special', spec: special.spec };
	const [head, ...rest] = spec.trim().split(/\s+/);
	switch (head?.toLowerCase()) {
		case 'key': {
			const mods = rest.filter((t) => t.startsWith('+')).map((t) => t.slice(1).toLowerCase());
			const key = rest.find((t) => !t.startsWith('+')) ?? 'NONE';
			return { type: 'key', key: key.toUpperCase(), mods };
		}
		case 'button':
		case 'mouse':
			return { type: 'button', button: Number(rest[0]) };
		case 'off':
		case 'none':
		case 'disabled':
			return { type: 'off' };
		default:
			return { type: 'other', spec };
	}
}

export function toSpec(m: Mapping): string {
	switch (m.type) {
		case 'key': {
			const orderedMods = orderModifiers(m.mods);
			const modTokens = orderedMods.map((x) => `+${x}`);
			if (m.key === 'NONE' && modTokens.length > 0) return ['key', ...modTokens].join(' ');
			return ['key', m.key, ...modTokens].join(' ');
		}
		case 'button':
			return `button ${m.button}`;
		case 'special':
			return m.spec;
		case 'off':
			return 'off';
		case 'other':
			return m.spec;
	}
}

/** Close to `Function::describe` in keymap.rs; only used where the daemon hasn't described it (the mock). */
export function describeFunction(spec: string, device?: string | null): string {
	const m = parseSpec(spec);
	if (m.type === 'off') return 'nothing';
	if (m.type === 'special') return SPECIAL_BY_SPEC.get(normalizeSpec(m.spec))?.label ?? m.spec;
	if (m.type === 'button') return `mouse button ${m.button}`;
	if (m.type === 'key') {
		if (m.key === 'NONE' && !m.mods.length) return 'empty key code (does nothing)';
		const orderedMods = orderModifiers(m.mods);
		if (m.key === 'NONE' && orderedMods.length === 1) {
			return MOD_BY_SPEC.get(orderedMods[0])?.fullLabel ?? orderedMods[0][0].toUpperCase() + title(orderedMods[0].slice(1));
		}
		const mods = orderedMods.map((x) => MOD_BY_SPEC.get(x)?.label ?? x[0].toUpperCase() + title(x.slice(1)));
		return [...mods, ...(m.key === 'NONE' ? [] : [title(m.key)])].join('+');
	}
	const [head, n] = spec.split(/\s+/);
	if (head === 'razer') {
		const name = razerKey(Number(n), device);
		return name ? name[0].toUpperCase() + name.slice(1) : 'Custom firmware action';
	}
	return spec;
}

/** A few characters for the key cap in the keyboard drawing. */
export function shortLabel(spec: string, device?: string | null): string {
	const m = parseSpec(spec);
	if (m.type === 'off') return 'Off';
	if (m.type === 'special') return SPECIAL_BY_SPEC.get(normalizeSpec(m.spec))?.short ?? m.spec.split(/\s+/)[0];
	if (m.type === 'button') return MOUSE_BUTTONS.find((b) => b.value === m.button)?.label.split(' ')[0] ?? `M${m.button}`;
	if (m.type === 'key') {
		const orderedMods = orderModifiers(m.mods);
		if (m.key === 'NONE') {
			if (!orderedMods.length) return '—';
			if (orderedMods.length === 1) return MOD_BY_SPEC.get(orderedMods[0])?.label ?? orderedMods[0].toUpperCase();
			return orderedMods.map((x) => (x.startsWith('r') ? 'R' : '') + x[1].toUpperCase()).join('+');
		}
		const base = SHORT[m.key] ?? (m.key.length <= 4 ? m.key : title(m.key).slice(0, 5));
		return orderedMods.length ? `${orderedMods.map((x) => (x.startsWith('r') ? 'R' : '') + x[1].toUpperCase()).join('')}+${base}` : base;
	}
	const [head, n] = spec.split(/\s+/);
	if (head === 'razer') return (device ? RAZER_CAPS[device]?.[Number(n)] : undefined) ?? 'Custom';
	if (head === 'dpi') return 'DPI';
	if (head === 'profile') return 'Prof';
	if (head === 'shortcut') return 'Scroll';
	if (head === 'media') return 'Media';
	if (head === 'macro') return 'Macro';
	if (head === 'lighting') return 'Light';
	if (head === 'power') return 'Power';
	return head;
}

/** Human names for the command dial's modes (uncoil_core::features::dial::DialMode). */
export const DIAL_MODES: Record<string, string> = {
	VOLUME: 'Volume',
	TRACK_SELECTOR: 'Track select',
	OLED_BRIGHTNESS: 'Screen brightness',
	LIGHTNING_BRIGHTNESS: 'Lighting brightness',
	SWITCH_APPS: 'Switch apps',
	ZOOM: 'Zoom',
	TRACK_JOGGING: 'Track jog',
	SCROLL_VERTICAL: 'Scroll',
	SCROLL_HORIZONTAL: 'Scroll sideways'
};

/** Key names as the keymap reports them, made readable ("OPEN_SQUARE_BRACKET" → "Open square bracket"). */
export const keyTitle = (name: string) => (name.length <= 3 ? name : title(name));

/** The swatch book's gels: one job each. */
export type Gel = 'yours' | 'media' | 'light' | 'system';
export const GEL_NAMES: Record<Gel, string> = {
	yours: 'Your change',
	media: 'Media & macros',
	light: 'Lighting',
	system: 'System'
};

const BW_GEL: Record<number, Gel> = { 1: 'system', 3: 'media', 4: 'media', 8: 'light', 9: 'light', 11: 'system', 76: 'system', 82: 'media', 83: 'media', 84: 'media', 85: 'media', 96: 'media' };
const MEDIA_KEYS = new Set(['MUTE', 'VOLUME_UP', 'VOLUME_DOWN']);
const RAZER_GEL: Record<string, Record<number, Gel>> = { [BLACKWIDOW]: BW_GEL };

/**
 * Which category gel a mapping carries, or null for a key doing its ordinary job. `changed` says the mapping
 * differs from what the key does normally (on the Fn layer: differs from the normal layer); user-edited
 * state is carried separately (for example `Cap.changed`).
 */
export function gelFor(spec: string, changed: boolean, device?: string | null): Gel | null {
	if (!changed) return null;
	const [head, n] = spec.trim().split(/\s+/);
	if (head === 'razer') return (device ? RAZER_GEL[device]?.[Number(n)] : undefined) ?? 'system';
	if (head === 'power' || head === 'profile' || head === 'dpi' || head === 'shortcut') return 'system';
	if (head === 'lighting') return 'light';
	if (head === 'media' || head === 'macro') return 'media';
	const m = parseSpec(spec);
	if (m.type === 'key' && !m.mods.length) {
		if (MEDIA_KEYS.has(m.key)) return 'media';
		if (m.key === 'POWER') return 'system';
	}
	return 'yours';
}

/** A short, human name for what a mapping does (lists and the details panel). */
export function actionName(spec: string, description: string, device?: string | null): string {
	const special = SPECIAL_BY_SPEC.get(normalizeSpec(spec));
	if (special) return special.label;
	const [head, ...rest] = spec.trim().split(/\s+/);
	const n = Number(rest[0]);
	switch (head) {
		case 'razer': {
			const name = razerKey(n, device);
			return name ? name[0].toUpperCase() + name.slice(1) : 'Custom firmware action';
		}
		case 'button':
		case 'mouse':
			return MOUSE_BUTTONS.find((b) => b.value === n)?.label ?? `Mouse button ${n}`;
		case 'dpi':
			return n === 5 ? 'DPI clutch (hold for slow aim)' : n === 6 ? 'Next DPI stage' : n === 7 ? 'Previous DPI stage' : 'DPI change';
		case 'profile':
			return n === 4 ? 'Next profile' : 'Profile switch';
		case 'shortcut':
			return 'Scroll wheel mode';
		case 'off':
			return 'Does nothing';
		default: {
			const m = parseSpec(spec);
			if (m.type === 'key') {
				if (m.key === 'NONE' && !m.mods.length) return 'Does nothing';
				const orderedMods = [...new Set(m.mods)].sort((a, b) => (MOD_ORDER.get(a) ?? 99) - (MOD_ORDER.get(b) ?? 99));
				if (m.key === 'NONE' && orderedMods.length === 1) {
					return MOD_BY_SPEC.get(orderedMods[0])?.fullLabel ?? description.replace(/ \(.*\)$/, '');
				}
				if (orderedMods.length > 0) {
					return [...orderedMods.map((x) => MOD_BY_SPEC.get(x)?.label ?? title(x)), ...(m.key === 'NONE' ? [] : [title(m.key)])].join(' + ');
				}
			}
			return description.replace(/ \(.*\)$/, '');
		}
	}
}
