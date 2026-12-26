// App-wide state: the config being edited and the daemon's last reported status.
import { getConfig, getStatus, saveConfig } from './api';
import { clearHwEffects } from './daemon.svelte';
import type { Config, Status, OpenRgbDevice } from './types';

export type SaveStatus = 'idle' | 'pending' | 'saving' | 'saved' | 'error' | 'conflict';

export const app = $state({
	config: null as Config | null,
	status: null as Status | null,
	/** True once the first status poll has answered, so we don't flash "not running" on launch. */
	statusKnown: false,
	saveError: null as string | null,
	saveConflict: false,
	loadError: null as string | null
});

export const saveState = $state({
	status: 'idle' as SaveStatus,
	savedJson: '',
	pending: false,
	saving: false
});

/** Ids of the devices the daemon reports as connected, sorted (for the desk and the preview). */
export const connectedIds = (): string[] => (app.status?.devices.map((d) => d.id) ?? []).toSorted();

/** What the desk depends on besides the config: connected device ids and the devices OpenRGB reports.
 * `key` changes when either changes, so the desk is fetched again only then. */
export function deskSources() {
	const connected = connectedIds();
	const external = $state.snapshot(app.status?.openrgb?.devices ?? []) as OpenRgbDevice[];
	return { connected, external, key: `${connected.join(',')}|${external.map((d) => `${d.id}:${d.leds}`).join(',')}` };
}

// ---- PC-side config undo / redo (never touches hardware or daemon commands) ------------------------
const MAX_HISTORY = 50;
const COALESCE_MS = 500;

const history = $state({
	undo: [] as string[],
	redo: [] as string[]
});

let lastCoalesceKey: string | null = null;
let lastCoalesceAt = 0;
let editGeneration = 0;

type LightingSnapshot = Pick<Config, 'effect' | 'brightness' | 'saturation' | 'desk'>;

const snapshotConfig = (config: Config): Config => structuredClone($state.snapshot(config)) as Config;
const pickLighting = (config: Config): LightingSnapshot => ({
	effect: structuredClone($state.snapshot(config.effect)),
	brightness: config.brightness,
	saturation: config.saturation,
	desk: structuredClone($state.snapshot(config.desk))
});
const applyLighting = (target: Config, snapshot: LightingSnapshot) => {
	target.effect = structuredClone(snapshot.effect);
	target.brightness = snapshot.brightness;
	target.saturation = snapshot.saturation;
	target.desk = structuredClone(snapshot.desk);
};
const isConflictError = (msg: string) => /changed outside|modified externally|conflict/i.test(msg);

export const canUndo = (): boolean => history.undo.length > 0;
export const canRedo = (): boolean => history.redo.length > 0;

export function clearConfigHistory() {
	history.undo = [];
	history.redo = [];
	lastCoalesceKey = null;
	lastCoalesceAt = 0;
}

/**
 * Snapshot the lighting fields BEFORE mutating them so Undo returns to that state without reverting
 * unrelated settings (display policy, FPS, OpenRGB).
 * Rapid edits sharing the same `coalesceKey` within 500 ms collapse into one undo step.
 */
export function recordConfigChange(coalesceKey?: string, before?: Config | string) {
	if (!app.config && before === undefined) return;
	editGeneration++;
	const beforeJson =
		typeof before === 'string'
			? (() => {
					try {
						return JSON.stringify(pickLighting(JSON.parse(before) as Config));
					} catch {
						return before;
					}
				})()
			: JSON.stringify(pickLighting(before ?? app.config!));

	history.redo = [];
	const now = Date.now();
	if (coalesceKey && coalesceKey === lastCoalesceKey && now - lastCoalesceAt <= COALESCE_MS) {
		lastCoalesceAt = now;
		return;
	}
	if (history.undo.length > 0 && history.undo[history.undo.length - 1] === beforeJson) {
		lastCoalesceKey = coalesceKey ?? null;
		lastCoalesceAt = now;
		return;
	}
	history.undo.push(beforeJson);
	if (history.undo.length > MAX_HISTORY) history.undo.shift();
	lastCoalesceKey = coalesceKey ?? null;
	lastCoalesceAt = now;
}

/** Replace `app.config` with a cloned snapshot, optionally scheduling a debounced PC-side save. */
export function applyConfigSnapshot(snapshot: Config, options: { save?: boolean } = {}) {
	const next = snapshotConfig(snapshot);
	app.config = next;
	if (options.save !== false) scheduleSave(next);
}

export function undoConfig(): boolean {
	if (!app.config) return false;
	const currentJson = JSON.stringify(pickLighting(app.config));
	while (history.undo.length > 0) {
		const targetJson = history.undo.pop()!;
		if (targetJson === currentJson) continue;
		history.redo.push(currentJson);
		if (history.redo.length > MAX_HISTORY) history.redo.shift();
		lastCoalesceKey = null;
		lastCoalesceAt = 0;
		applyLighting(app.config, JSON.parse(targetJson) as LightingSnapshot);
		scheduleSave(app.config);
		return true;
	}
	return false;
}

export function redoConfig(): boolean {
	if (!app.config) return false;
	const currentJson = JSON.stringify(pickLighting(app.config));
	while (history.redo.length > 0) {
		const targetJson = history.redo.pop()!;
		if (targetJson === currentJson) continue;
		history.undo.push(currentJson);
		if (history.undo.length > MAX_HISTORY) history.undo.shift();
		lastCoalesceKey = null;
		lastCoalesceAt = 0;
		applyLighting(app.config, JSON.parse(targetJson) as LightingSnapshot);
		scheduleSave(app.config);
		return true;
	}
	return false;
}

function isTextEditable(target: EventTarget | null): boolean {
	if (!(target instanceof HTMLElement)) return false;
	if (target.isContentEditable) return true;
	if (target.tagName === 'TEXTAREA') return true;
	if (target.tagName === 'INPUT') {
		const type = (target as HTMLInputElement).type.toLowerCase();
		return !['range', 'checkbox', 'radio', 'button', 'submit', 'reset', 'color'].includes(type);
	}
	return false;
}

/** Handle Ctrl/Cmd+Z, Ctrl/Cmd+Shift+Z, and non-Mac Ctrl+Y without intercepting text inputs. */
export function handleUndoRedoKeydown(e: KeyboardEvent): boolean {
	if (e.defaultPrevented || isTextEditable(e.target)) return false;
	const isMac = typeof navigator !== 'undefined' && /Mac/i.test(navigator.userAgent);
	const mod = isMac ? e.metaKey && !e.ctrlKey : e.ctrlKey && !e.metaKey;
	if (!mod || e.altKey) return false;
	const key = e.key.toLowerCase();
	if (key === 'z' && !e.shiftKey) {
		if (!canUndo()) return false;
		e.preventDefault();
		return undoConfig();
	}
	if ((key === 'z' && e.shiftKey) || (!isMac && key === 'y' && !e.shiftKey)) {
		if (!canRedo()) return false;
		e.preventDefault();
		return redoConfig();
	}
	return false;
}

let shortcutRefs = 0;
const onWindowKeydown = (e: KeyboardEvent) => {
	handleUndoRedoKeydown(e);
};

/** Ref-counted window listener so mounting in views and/or `+page.svelte` never double-triggers. */
export function installConfigUndoShortcuts(): () => void {
	if (typeof window === 'undefined') return () => {};
	if (shortcutRefs === 0) window.addEventListener('keydown', onWindowKeydown);
	shortcutRefs++;
	let disposed = false;
	return () => {
		if (disposed) return;
		disposed = true;
		shortcutRefs = Math.max(0, shortcutRefs - 1);
		if (shortcutRefs === 0) window.removeEventListener('keydown', onWindowKeydown);
	};
}

// ---- config persistence, baseline tracking & recovery ---------------------------------------------
let saveTimer: ReturnType<typeof setTimeout> | undefined;
let debouncedConfig: Config | null = null;
let debouncedJson = '';
let writeQueueConfig: Config | null = null;
let writeQueueJson = '';
let activeSave: Promise<boolean> | null = null;
let lastAttemptedConfig: Config | null = null;

function clearPendingTimer() {
	clearTimeout(saveTimer);
	saveTimer = undefined;
}

/** True when a save is debounced, queued, in-flight, or `app.config` differs from `savedJson`. */
export function hasPendingSave(): boolean {
	if (saveState.pending || saveState.saving) return true;
	if (app.config && saveState.savedJson) {
		return JSON.stringify($state.snapshot(app.config)) !== saveState.savedJson;
	}
	return false;
}

/** Reset the saved baseline and cancel any pending save timer (optionally keeping undo history). */
export function resetConfigBaseline(config: Config | null, options: { clearHistory?: boolean } = {}) {
	clearPendingTimer();
	debouncedConfig = null;
	debouncedJson = '';
	writeQueueConfig = null;
	writeQueueJson = '';
	lastAttemptedConfig = null;
	saveState.savedJson = config ? JSON.stringify($state.snapshot(config)) : '';
	saveState.pending = false;
	saveState.status = 'idle';
	app.saveError = null;
	app.saveConflict = false;
	if (options.clearHistory !== false) clearConfigHistory();
}

const stripScenes = (json: string): string => {
	if (!json) return '';
	try {
		const parsed = JSON.parse(json) as Config;
		return JSON.stringify({ ...parsed, scenes: undefined });
	} catch {
		return json;
	}
};

function drainSaves(force = false): Promise<boolean> {
	if (activeSave) return activeSave;
	if (!force && app.saveConflict) return Promise.resolve(false);
	activeSave = (async () => {
		let ok = true;
		while (writeQueueConfig) {
			const cfg = writeQueueConfig;
			const json = writeQueueJson;
			writeQueueConfig = null;
			writeQueueJson = '';
			if (!force && json === saveState.savedJson && !app.saveError && !app.saveConflict) {
				saveState.pending = !!debouncedConfig;
				continue;
			}
			const prevSavedJson = saveState.savedJson;
			lastAttemptedConfig = cfg;
			saveState.saving = true;
			saveState.status = 'saving';
			try {
				await saveConfig(cfg, force);
				if (stripScenes(json) !== stripScenes(prevSavedJson)) clearHwEffects();
				force = false;
				saveState.savedJson = json;
				app.saveError = null;
				app.saveConflict = false;
				if (debouncedConfig && !saveTimer) armSaveTimer();
				saveState.status = debouncedConfig || writeQueueConfig ? 'pending' : 'saved';
				ok = true;
			} catch (e) {
				const msg = String(e);
				const conflict = isConflictError(msg);
				app.saveError = msg;
				app.saveConflict = conflict;
				saveState.status = conflict ? 'conflict' : 'error';
				ok = false;
				if (conflict) break;
			} finally {
				saveState.saving = false;
				saveState.pending = !!debouncedConfig || !!writeQueueConfig;
			}
		}
		return ok;
	})().finally(() => {
		activeSave = null;
	});
	return activeSave;
}

export async function loadConfig(): Promise<boolean> {
	try {
		const loaded = await getConfig();
		app.config = loaded;
		app.loadError = null;
		resetConfigBaseline(loaded);
		return true;
	} catch (e) {
		app.loadError = String(e);
		return false;
	}
}

/** Discard pending debounced writes and reload `config.json` from disk. */
export async function reloadConfig(options: { onlyIfClean?: boolean } = {}): Promise<boolean> {
	if (options.onlyIfClean) {
		const gen = editGeneration;
		try {
			const loaded = await getConfig();
			if (editGeneration !== gen || hasPendingSave() || app.saveConflict) {
				clearPendingTimer();
				writeQueueConfig = null;
				writeQueueJson = '';
				app.saveConflict = true;
				app.saveError = 'config.json was changed outside the app. Keep your changes or reload the file.';
				saveState.status = 'conflict';
				return false;
			}
			app.config = loaded;
			app.loadError = null;
			resetConfigBaseline(loaded);
			return true;
		} catch (e) {
			app.loadError = String(e);
			return false;
		}
	}
	clearPendingTimer();
	debouncedConfig = null;
	debouncedJson = '';
	writeQueueConfig = null;
	writeQueueJson = '';
	saveState.pending = false;
	app.saveError = null;
	app.saveConflict = false;
	saveState.status = 'idle';
	return loadConfig();
}

function armSaveTimer() {
	clearPendingTimer();
	saveTimer = setTimeout(() => {
		saveTimer = undefined;
		if (!debouncedConfig || app.saveConflict) return;
		writeQueueConfig = debouncedConfig;
		writeQueueJson = debouncedJson;
		debouncedConfig = null;
		debouncedJson = '';
		void drainSaves();
	}, 300);
}

/** Persist the config ~300 ms after the last change; the daemon hot-reloads the file. */
export function scheduleSave(config: Config) {
	const snap = snapshotConfig(config);
	const json = JSON.stringify(snap);
	if (json === saveState.savedJson && !saveState.saving && !app.saveError && !app.saveConflict) {
		clearPendingTimer();
		debouncedConfig = null;
		debouncedJson = '';
		saveState.pending = !!writeQueueConfig;
		return;
	}
	editGeneration++;
	debouncedConfig = snap;
	debouncedJson = json;
	saveState.pending = true;
	if (!saveState.saving && !app.saveError && !app.saveConflict) {
		saveState.status = 'pending';
	}
	clearPendingTimer();
	if (app.saveConflict) return;
	armSaveTimer();
}

/** Immediately flush pending debounced or unsaved config edits until settled or failed. */
export async function flushSave(): Promise<boolean> {
	while (true) {
		clearPendingTimer();
		if (debouncedConfig) {
			writeQueueConfig = debouncedConfig;
			writeQueueJson = debouncedJson;
			debouncedConfig = null;
			debouncedJson = '';
		} else if (!writeQueueConfig && app.config && saveState.savedJson && !app.saveConflict) {
			const snap = snapshotConfig(app.config);
			const json = JSON.stringify(snap);
			if (json !== saveState.savedJson) {
				writeQueueConfig = snap;
				writeQueueJson = json;
			}
		}
		if (activeSave) {
			const ok = await activeSave;
			if (!ok || app.saveConflict) return false;
			continue;
		}
		if (writeQueueConfig) {
			const ok = await drainSaves();
			if (!ok || app.saveConflict) return false;
			continue;
		}
		return !app.saveError && !app.saveConflict;
	}
}

/** Retry saving the current config (or last attempted snapshot); forces overwrite after a conflict. */
export async function retrySave(force?: boolean): Promise<boolean> {
	clearPendingTimer();
	const cfg = app.config ? snapshotConfig(app.config) : lastAttemptedConfig;
	if (!cfg) return false;
	const shouldForce = force ?? app.saveConflict;
	const json = JSON.stringify(cfg);
	debouncedConfig = null;
	debouncedJson = '';
	writeQueueConfig = cfg;
	writeQueueJson = json;
	saveState.pending = true;
	if (activeSave) await activeSave;
	return drainSaves(shouldForce);
}

let unloadRefs = 0;
const onBeforeUnload = () => {
	if (hasPendingSave()) void flushSave();
};

/** Ref-counted `beforeunload` handler to flush pending debounced saves when closing the window. */
export function installFlushOnUnload(): () => void {
	if (typeof window === 'undefined') return () => {};
	if (unloadRefs === 0) window.addEventListener('beforeunload', onBeforeUnload);
	unloadRefs++;
	let disposed = false;
	return () => {
		if (disposed) return;
		disposed = true;
		unloadRefs = Math.max(0, unloadRefs - 1);
		if (unloadRefs === 0) window.removeEventListener('beforeunload', onBeforeUnload);
	};
}

export async function pollStatus() {
	try {
		app.status = await getStatus();
	} catch {
		app.status = null;
	}
	app.statusKnown = true;
}
