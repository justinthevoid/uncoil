// Mirrors of the serde types in uncoil-core. Keep in sync with crates/uncoil-core/src/{config,effect,layout}.rs.

/** `color::Rgb` is a tuple struct, so serde writes it as `[r, g, b]`. */
export type Rgb = [number, number, number];

export type WaveEffect = {
	kind: 'wave';
	/** 0 = sweeps left to right, 90 = back to front. */
	angle_deg: number;
	/** Seconds for one colour cycle to pass a point (higher = slower). */
	period_s: number;
	/** Width of one full rainbow, in key units. */
	wavelength: number;
	reverse: boolean;
};
export type SpectrumEffect = { kind: 'spectrum'; period_s: number };
export type StaticEffect = { kind: 'static'; color: Rgb };
export type OffEffect = { kind: 'off' };
/** Fades in and out. No colours = cycles through the rainbow; one or two colours alternate. */
export type BreathingEffect = { kind: 'breathing'; colors: Rgb[]; period_s: number };
/** Random LEDs twinkle. No colours = random hues. `density` = share of LEDs lit at once (0..1). */
export type StarlightEffect = { kind: 'starlight'; colors: Rgb[]; density: number; twinkle_s: number };
/** Flames rising from the front edge of the desk. `height` 0..1 of the desk depth; `speed` 0.25..3. */
export type FireEffect = { kind: 'fire'; speed: number; height: number };
/** A rainbow turning around a centre point (desk units; null = the keyboard's centre). */
export type WheelEffect = { kind: 'wheel'; period_s: number; reverse: boolean; center: [number, number] | null };
/** Keys light up when pressed and fade. `color` null = a new rainbow hue per press. Needs key input. */
export type ReactiveEffect = { kind: 'reactive'; color: Rgb | null; fade_s: number };
/** A ring spreads across the desk from each pressed key. Needs key input. */
export type RippleEffect = { kind: 'ripple'; color: Rgb | null; speed: number; width: number; fade_s: number };
export type MeterOrigin = 'left' | 'center';
export type MeterPalette = 'meter' | 'single' | 'rainbow';
export type MeterBackground = 'transparent' | 'off' | 'color';
/** The desk (or targeted device) fills with the system audio level. */
export type AudioMeterEffect = {
	kind: 'audio_meter';
	sensitivity: number;
	origin: MeterOrigin;
	palette: MeterPalette;
	color: Rgb | null;
	background: MeterBackground;
	background_color: Rgb | null;
};
/** A layered composition (Chroma Studio style), bottom layer first. */
export type StudioEffect = { kind: 'studio'; layers: StudioLayer[] };

/** Any effect that can be a layer (everything but a studio). */
export type LayerEffect =
	| WaveEffect
	| SpectrumEffect
	| StaticEffect
	| OffEffect
	| BreathingEffect
	| StarlightEffect
	| FireEffect
	| WheelEffect
	| ReactiveEffect
	| RippleEffect
	| AudioMeterEffect;
export type Effect = LayerEffect | StudioEffect;
export type EffectKind = Effect['kind'];

/** Which LEDs a layer covers. Shape names are the desk layout's (e.g. "W", "Left Shift", "Logo", "Edge"). */
export type Mask =
	| { kind: 'all' }
	| { kind: 'devices'; ids: string[] }
	| { kind: 'keys'; device: string; shapes: string[] }
	/** Any lights on any devices, as [device id, shape name] pairs. */
	| { kind: 'lights'; lights: [string, string][] };

export interface StudioLayer {
	name: string;
	enabled: boolean;
	/** 0..1. Effects with their own transparency (reactive, ripple, starlight, audio meter) multiply this. */
	opacity: number;
	effect: LayerEffect;
	mask: Mask;
}

/** A simulated key press for the preview: desk position and time (seconds, same clock as `t`). */
export interface PreviewPress {
	x: number;
	y: number;
	t: number;
}

export interface DisplayPolicy {
	off_when_display_off: boolean;
	dim_level: number;
	fade_s: number;
}

export interface Placement {
	x: number;
	y: number;
}

export interface LightingScene {
	id: string;
	name: string;
	effect: Effect;
	brightness: number;
	saturation: number;
	pinned_to_tray: boolean;
}

export interface Config {
	effect: Effect;
	brightness: number;
	saturation: number;
	fps: number;
	display: DisplayPolicy;
	desk: Record<string, Placement>;
	/** Older configs: `true` means `openrgb.mode = "hardware"`. Kept while the engine still reads it. */
	openrgb_hardware_rainbow?: boolean;
	openrgb?: OpenRgbConfig;
	/** Saved lighting presets (omitted from JSON when empty so `Config::default()` stays unchanged). */
	scenes?: LightingScene[];
}

/** How uncoil uses OpenRGB for the PC's other lighting (motherboard, RAM, GPU). */
export type OpenRgbMode = 'off' | 'hardware' | 'live';

export interface OpenRgbConfig {
	/** `hardware`: hand off once at sign-in (each listed device on its own built-in mode). `live`: follow the desk effect. */
	mode?: OpenRgbMode;
	/** What the hardware hand-off sets: each device (part of its OpenRGB name) and the hardware mode to use. */
	devices: { match: string; mode: string; ram?: boolean }[];
	/** Live mode: the SDK server port (default 6742) and device names (parts of) to leave alone. */
	live?: OpenRgbLive;
}

export interface Shape {
	name: string;
	row: number;
	col: number;
	x: number;
	y: number;
	w: number;
	h: number;
	is_key: boolean;
}

export type DeviceKind = 'keyboard' | 'mouse' | 'mousemat' | 'headset' | 'other';

export interface DeskDevice {
	id: string;
	name: string;
	kind: DeviceKind;
	/** Where it sits: its origin, as config.desk places it (dragging it on the desk writes a new one). */
	at: { x: number; y: number };
	x: number;
	y: number;
	w: number;
	h: number;
	shapes: Shape[];
}

export interface DeviceStatus {
	id: string;
	name: string;
	product_id: number;
	connection: string;
	fps: number;
	busy_retries: number;
	errors: number;
}

export interface Status {
	pid: number;
	version: string;
	started_unix: number;
	updated_unix: number;
	display: string;
	level: number;
	devices: DeviceStatus[];
	/** The daemon's own footprint: private memory, CPU as % of one core, executable size. */
	memory_bytes: number;
	cpu_percent: number;
	exe_bytes: number;
	/** Razer devices (vendor 0x1532) connected with no device definition. Missing from older engines. */
	unknown_devices: UnknownDevice[];
	/** Other programs running that drive the same devices. Missing from older engines. */
	conflicts?: Conflict[];
	/** The live OpenRGB connection. Missing from older engines. */
	openrgb?: OpenRgbStatus;
}

/** A program that drives the same devices, seen running: its name and a plain sentence about what to do. */
export interface Conflict {
	app: string;
	detail: string;
}

export type OpenRgbState = 'off' | 'waiting' | 'connected' | 'error';

/** One zone of an OpenRGB device, enough for the desk to lay its LEDs out (`uncoil_core::layout::ExternalZone`). */
export interface ExternalZone {
	name: string;
	kind: 'single' | 'linear' | 'matrix';
	leds: number;
	matrix?: { width: number; height: number; map: (number | null)[] };
}

export interface OpenRgbDevice {
	id: string;
	name: string;
	leds: number;
	zones?: ExternalZone[];
}

export interface OpenRgbStatus {
	state: OpenRgbState;
	/** Plain words about the state (why it failed, what it waits for). */
	detail: string | null;
	/** `id` is `openrgb:<slug>`, the id the desk uses. */
	devices: OpenRgbDevice[];
	/** Devices left to a program that lights them itself while it runs (iCUE, Armoury Crate). Missing from older engines. */
	held?: OpenRgbHeld[];
	/** The programs a device can be pinned to (the owners table). Missing from older engines. */
	programs?: string[];
	/** The OpenRGB server was started by uncoil's own task. */
	ours: boolean;
}

/** `openrgb.live` (`uncoil_core::config::OpenRgbLive`). */
export interface OpenRgbLive {
	port: number;
	exclude: string[];
	pins?: OpenRgbPin[];
}

/** `openrgb.live.pins[]` (`uncoil_core::config::OpenRgbPin`): who lights a device. `to` is `uncoil` or a program from `programs`. */
export interface OpenRgbPin {
	match: string;
	to: string;
}

/** A device OpenRGB lists that uncoil leaves to another program right now (`uncoil_core::ipc::OpenRgbHeld`). */
export interface OpenRgbHeld {
	name: string;
	/** The program that has it ("Corsair iCUE"). */
	by: string;
}

export interface UnknownDevice {
	product_id: number;
	interfaces: number[];
}

// ---- control pipe (uncoil_core::ipc). Keep in sync with crates/uncoil-core/src/{ipc,features/*}.rs ----

export type Feature = 'lighting' | 'hw_effects' | 'keymap' | 'profiles' | 'dial' | 'oled' | 'dpi' | 'poll_rate' | 'power' | 'scroll' | 'actuation';
/** `experimental`: set up from OpenRazer/OpenRGB data, not yet confirmed on real hardware. */
export type Support = 'supported' | 'experimental';
/** A read-only check that gates onboard writes on experimental devices. Supported devices: `not_needed`. */
export type CheckState = 'passed' | 'failed' | 'untested' | 'not_needed';
export interface FeatureCheck {
	feature: Feature;
	state: CheckState;
	detail: string | null;
}
/** `hypershift` is the Fn layer. */
export type Layer = 'normal' | 'hypershift';

export interface DeviceInfo {
	id: string;
	name: string;
	kind: DeviceKind;
	product_id: number;
	connection: string;
	features: Feature[];
	/** Firmware effect spec showing instead of the software effect, e.g. `"wave left speed 40"`. */
	hw_effect: string | null;
	support: Support;
}

export interface KeyInfo {
	id: number;
	name: string;
	/** Matches a keyboard shape name in the desk layout. */
	led: string | null;
}

export interface ActuationCapabilities {
	min_tenths: number;
	max_tenths: number;
	step_tenths: number;
	default_tenths: number;
	keys: KeyInfo[];
}

export interface KeyActuation {
	profile: number;
	key: number;
	name: string;
	led?: string | null;
	threshold: { release_raw: number; press_raw: number };
	press_tenths: number;
	release_tenths: number;
	has_original: boolean;
	original_press_tenths?: number | null;
	ambiguous_original: boolean;
}

export interface ActuationDump {
	profile: number;
	active_profile: number | null;
	profiles: number[];
	keys: KeyActuation[];
}

export interface ActuationWriteResult {
	profile: number;
	before: KeyActuation[];
	after: KeyActuation[];
	applied_keys: number[];
	unchanged_keys: number[];
	skipped_keys: number[];
	unknown_keys: number[];
	verified: boolean;
	unchanged: boolean;
	partial_error?: string | null;
}

export interface Capabilities {
	id: string;
	name: string;
	kind: DeviceKind;
	connected: boolean;
	features: Feature[];
	hw_effects: string[];
	keymap_layers: Layer[];
	keys: KeyInfo[];
	dial_modes: string[];
	/** With `probe`: the lighting regions and firmware effects the device itself reports. */
	probed?: LightingProbe | null;
	support: Support;
	checks: FeatureCheck[];
	/** Features of a supported device not yet confirmed on it (their writes wait for a check). */
	unverified?: Feature[];
	actuation?: ActuationCapabilities | null;
	dpi_storage?: 'nostore' | 'varstore' | null;
	dpi_step?: number | null;
	scroll_modes?: ('tactile' | 'free_spin' | 'precision_tactile')[];
}

/** `capabilities` with `probe`: `0F/80` regions and, per region LED, the firmware effects it lists. */
export interface LightingProbe {
	regions: { led: number; rows: number; cols: number }[];
	effects: [number, string[]][];
}

export interface KeyMapping {
	profile: number;
	key: number;
	name: string;
	layer: Layer;
	/** Spec string, e.g. `"key PRINT_SCREEN"`, `"razer 11"`, `"button 4"`, `"off"`. */
	function: string;
	description: string;
	/** Factory mapping on the normal layer, when recorded in the device definition. */
	default_function?: string | null;
	/** True when the journal has a recorded original for this key on this profile and layer. */
	has_original?: boolean;
	/** Original mapping recorded before uncoil's first write attempt to this key. */
	original_function?: string | null;
}

export interface WriteResult<T> {
	before: T;
	after: T;
	verified: boolean;
	unchanged: boolean;
}

export interface ProfileInfo {
	max: number;
	count: number;
	ids: number[];
	active: number | null;
}

export interface DialState {
	profile: number;
	mode_id: number;
	mode: string | null;
	display_order: number;
	enabled_functions: number;
}

export interface OledState {
	brightness: number | null;
	home_screen: string | null;
	home_screen_index: number | null;
	time_to_home: number | null;
	time_to_dim_minutes: number | null;
	language: number | null;
	active_item: string | null;
	low_battery_warning_percent: number | null;
	low_power_mode: boolean | null;
	animations_enabled: boolean[] | null;
	screensaver: number[] | null;
}

export interface EffectState {
	effect: string | null;
	storage: 'session' | 'onboard';
}

export interface Dpi {
	x: number;
	y: number;
}

/** `performance.get`. Fields are null when the device doesn't support or couldn't read them. */
export interface PerformanceState {
	dpi: Dpi | null;
	dpi_min: number | null;
	dpi_max: number | null;
	/** `active` is 1-based. */
	stages: { active: number; list: Dpi[] } | null;
	/** 0 when stages aren't supported. */
	stages_max: number;
	poll_hz: number | null;
	/** [] when the polling rate can't be changed. */
	poll_rates: number[];
}

/** Cached wireless battery reading from the app's background battery monitor (src-tauri `battery::BatteryReading`). */
export interface BatteryReading {
	id: string;
	name: string;
	battery_pct: number | null;
	charging: boolean | null;
	updated_unix: number;
}

/** `power.get`. */
export interface PowerState {
	battery_pct: number | null;
	charging: boolean | null;
	idle_s: number | null;
	idle_range: [number, number] | null;
	low_battery_pct: number | null;
	low_battery_range: [number, number] | null;
}

/** `scroll.get`. null = not supported or unreadable. `scroll.set` takes any of them plus `write: true`. */
export interface ScrollState {
	mode: 'tactile' | 'free_spin' | 'precision_tactile' | null;
	acceleration: boolean | null;
	smart_reel: boolean | null;
}

/** `info.get` (any device, read-only). null = not reported. */
export interface DeviceDetails {
	/** e.g. "1.04". */
	firmware: string | null;
	/** Keyboards: e.g. "US (ANSI)"; null for a code uncoil doesn't know (then `layout_code` has it). */
	layout: string | null;
	layout_code: number | null;
	/** "Black", "Quartz", "Mercury". */
	variant: string | null;
}

/** Appearance override for the app window. */
export type Theme = 'system' | 'light' | 'dark';

/** The app's own preferences (src-tauri `AppSettings`, `%APPDATA%\uncoil\app.json`), not the engine's config. */
export interface AppSettings {
	/** Closing the window hides it to the tray instead of quitting. */
	close_to_tray: boolean;
	/** Start hidden in the tray when Windows starts (autostart with `--tray`). */
	start_in_tray: boolean;
	battery_notifications: boolean;
	/** Percent; a second warning comes at 10 %. */
	battery_threshold: number;
	/** Window appearance override; missing on older files means `system`. */
	theme?: Theme;
}

/** Tail of the daemon's log file (`uncoild.log`), with home-directory paths redacted. */
export interface EngineLog {
	exists: boolean;
	lines: string[];
	truncated: boolean;
}
