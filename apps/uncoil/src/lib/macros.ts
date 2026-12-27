// Macros stored in the device: the step text the engine reads (uncoil_core::features::macros::parse_steps),
// and turning recorded key presses into it.

/** The engine answers steps separated by commas; the editor shows one per line. */
export const toLines = (steps: string) => steps.split(', ').join('\n');

const CODES: Record<string, string> = {
	Enter: 'ENTER',
	Escape: 'ESCAPE',
	Backspace: 'BACKSPACE',
	Tab: 'TAB',
	Space: 'SPACE',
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
	ContextMenu: 'APPLICATION',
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
	IntlBackslash: 'NON_US_BACKSLASH',
	NumLock: 'NUM_LOCK',
	NumpadDivide: 'KP_SLASH',
	NumpadMultiply: 'KP_ASTERISK',
	NumpadSubtract: 'KP_MINUS',
	NumpadAdd: 'KP_PLUS',
	NumpadEnter: 'KP_ENTER',
	NumpadDecimal: 'KP_PERIOD',
	NumpadEqual: 'KP_EQUAL',
	ControlLeft: 'LCTRL',
	ShiftLeft: 'LSHIFT',
	AltLeft: 'LALT',
	MetaLeft: 'LWIN',
	ControlRight: 'RCTRL',
	ShiftRight: 'RSHIFT',
	AltRight: 'RALT',
	MetaRight: 'RWIN'
};

/** The engine's name for a physical key (`KeyboardEvent.code`), or null for one a macro can't hold. */
export function keyFromCode(code: string): string | null {
	const m = /^(?:Key([A-Z])|Digit(\d)|(F\d{1,2})|Numpad(\d))$/.exec(code);
	if (m) return m[1] ?? m[2] ?? m[3] ?? `KP_${m[4]}`;
	return CODES[code] ?? null;
}

/** Every name [`keyFromCode`] can give, checked against the engine by scripts/check-mirror.mjs. */
export const RECORDABLE = Object.values(CODES);

/** Turns key events into steps. Keys pressed together and let go become one `tap A+B`. */
export class Recorder {
	private events: { down: boolean; key: string }[] = [];
	private held = new Set<string>();

	/** Feed one key event; returns finished lines once every key is up again. */
	key(down: boolean, code: string): string[] {
		const key = keyFromCode(code);
		// a repeat, or the release of a key pressed before recording started
		if (!key || this.held.has(key) === down) return [];
		if (down) this.held.add(key);
		else this.held.delete(key);
		this.events.push({ down, key });
		return this.held.size ? [] : this.flush();
	}

	/** Finish now, letting go of anything still held. */
	stop(): string[] {
		for (const key of [...this.held].reverse()) this.events.push({ down: false, key });
		this.held.clear();
		return this.flush();
	}

	private flush(): string[] {
		const ev = this.events;
		this.events = [];
		if (!ev.length) return [];
		const downs = ev.findIndex((e) => !e.down);
		if (downs * 2 === ev.length) return [`tap ${ev.slice(0, downs).map((e) => e.key).join('+')}`];
		// a short pause between events, so programs see the keys in this order
		return ev.flatMap((e, i) => [...(i ? ['wait 20'] : []), `${e.down ? 'down' : 'up'} ${e.key}`]);
	}
}
