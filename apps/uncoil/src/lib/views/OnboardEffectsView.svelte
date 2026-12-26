<script lang="ts">
	import { onMount, untrack } from 'svelte';
	import Workspace from '#lib/components/Workspace.svelte';
	import { pageTitle } from '#lib/pages.ts';
	import OptionList from '#lib/components/OptionList.svelte';
	import Segmented from '#lib/components/Segmented.svelte';
	import Slider from '#lib/components/Slider.svelte';
	import GelPicker from '#lib/components/GelPicker.svelte';
	import CheckNotice from '#lib/components/CheckNotice.svelte';
	import WriteButton from '#lib/components/WriteButton.svelte';
	import PipeUnavailable from '#lib/components/PipeUnavailable.svelte';
	import { daemon } from '#lib/api.ts';
	import { pipe, loadDevices, errorText, experimentalBadge } from '#lib/daemon.svelte.ts';
	import { locked } from '#lib/checks.ts';
	import { GELS, toHex } from '#lib/effects.ts';
	import type { Capabilities, DeviceKind, EffectState, Feature, FeatureCheck, Rgb } from '#lib/types.ts';

	let { deviceId }: { deviceId: string } = $props();

	onMount(() => {
		loadDevices();
	});
	const device = $derived(pipe.devices.find((d) => d.id === deviceId) ?? null);
	const present = $derived(!!device);
	let caps = $state<Capabilities | null>(null);
	let hasLoaded = $state(false);
	let lastKind = $state<DeviceKind | undefined>(undefined);
	let lastFeatures = $state<Feature[]>([]);
	const kind = $derived(device?.kind ?? caps?.kind ?? lastKind);
	const features = $derived(device?.features ?? caps?.features ?? lastFeatures);
	const canSoftware = $derived(features.includes('lighting'));
	const word = $derived(kind === 'keyboard' ? 'keyboard' : kind === 'mouse' ? 'mouse' : kind === 'mousemat' ? 'mat' : 'device');

	const LABEL: Record<string, string> = {
		off: 'Off',
		static: 'Static',
		breathing: 'Breathing',
		spectrum: 'Spectrum',
		wave: 'Wave',
		wheel: 'Wheel',
		reactive: 'Reactive',
		starlight: 'Starlight'
	};

	let name = $state('spectrum');
	let color = $state<Rgb>([224, 163, 62]);
	let color2 = $state<Rgb>([77, 127, 184]);
	let colorMode = $state<'random' | 'one' | 'two'>('one');
	let dir = $state<'left' | 'right'>('left');
	let speed = $state(40);
	let busy = $state(false);
	let savingOnboard = $state(false);
	let openConfirm = $state(false);
	let note = $state<{ ok: boolean; text: string } | null>(null);

	let loadedFor = '';
	let loadToken = 0;

	$effect(() => {
		const id = deviceId;
		if (id !== loadedFor) {
			loadedFor = id;
			loadToken++;
			caps = null;
			hasLoaded = false;
			lastKind = undefined;
			lastFeatures = [];
			busy = false;
			savingOnboard = false;
			openConfirm = false;
			note = null;
		}
		if (present) {
			const dev = untrack(() => device);
			if (dev) {
				lastKind = dev.kind;
				lastFeatures = [...dev.features];
			}
			const token = ++loadToken;
			untrack(() => {
				daemon<Capabilities>('capabilities', id)
					.then((c) => {
						if (token !== loadToken || id !== deviceId) return;
						caps = c;
						lastKind = c.kind;
						lastFeatures = [...c.features];
						hasLoaded = true;
						if (c.hw_effects.length && !c.hw_effects.includes(name)) {
							const cur = device?.hw_effect?.split(' ')[0] ?? null;
							name = cur && c.hw_effects.includes(cur) ? cur : c.hw_effects[0];
						}
					})
					.catch(() => {
						if (token !== loadToken || id !== deviceId) return;
						caps = null;
					});
			});
		} else {
			loadToken++;
			caps = null;
			busy = false;
			savingOnboard = false;
			openConfirm = false;
		}
	});

	const runningKind = $derived(device?.hw_effect ? device.hw_effect.split(' ')[0] : null);
	const hwLocked = $derived(locked(caps, 'hw_effects'));
	const onchecks = (checks: FeatureCheck[]) => caps && (caps = { ...caps, checks });

	const colorName = (rgb: Rgb) => {
		const h = toHex(rgb).toLowerCase();
		return GELS.find((g) => g.hex.toLowerCase() === h)?.name ?? h.toUpperCase();
	};

	const spec = $derived.by(() => {
		switch (name) {
			case 'static':
			case 'reactive':
				return `${name} ${toHex(color)}`;
			case 'breathing':
			case 'starlight':
				return colorMode === 'random' ? name : colorMode === 'two' ? `${name} ${toHex(color)} ${toHex(color2)}` : `${name} ${toHex(color)}`;
			case 'wave':
			case 'wheel':
				return `${name} ${dir} speed ${speed}`;
			default:
				return name;
		}
	});

	const saveSummary = $derived.by(() => {
		const label = LABEL[name] ?? name;
		switch (name) {
			case 'static':
			case 'reactive':
				return `Built-in effect · ${label} · ${colorName(color)}`;
			case 'breathing':
			case 'starlight':
				if (colorMode === 'random') return `Built-in effect · ${label} · Random`;
				if (colorMode === 'two') return `Built-in effect · ${label} · ${colorName(color)} & ${colorName(color2)}`;
				return `Built-in effect · ${label} · ${colorName(color)}`;
			case 'wave':
			case 'wheel':
				return `Built-in effect · ${label} · ${dir === 'left' ? 'Left' : 'Right'}, speed ${speed}`;
			default:
				return `Built-in effect · ${label}`;
		}
	});

	async function run(mode: 'session' | 'onboard' | 'software') {
		const id = deviceId;
		busy = true;
		savingOnboard = mode === 'onboard';
		note = null;
		try {
			const r =
				mode === 'software'
					? await daemon<EffectState>('effect.software', id)
					: mode === 'onboard'
						? await daemon<EffectState>('effect.hw', id, { effect: spec, storage: 'onboard', write: true })
						: await daemon<EffectState>('effect.hw', id, { effect: spec });
			pipe.devices = pipe.devices.map((d) => (d.id === id ? { ...d, hw_effect: r.effect } : d));
			if (id !== deviceId) return;
			const fx = r.effect ? (LABEL[r.effect.split(' ')[0]] ?? r.effect).toLowerCase() : null;
			if (mode === 'software' || !fx) {
				note = { ok: true, text: 'Back on uncoil’s desk-wide effect.' };
			} else if (mode === 'onboard') {
				note = { ok: true, text: `The ${word} accepted the save for built-in ${fx}; it can’t be read back. It is running now.` };
			} else {
				note = { ok: true, text: `Running built-in ${fx} for this session.` };
			}
		} catch (e) {
			if (id !== deviceId) return;
			note = { ok: false, text: errorText(e) };
		} finally {
			if (id === deviceId) {
				busy = false;
				savingOnboard = false;
			}
		}
	}
</script>

{#if !pipe.loaded}
	<p class="loading">Connecting to the engine…</p>
{:else if pipe.unreachable || (!device && !hasLoaded)}
	<PipeUnavailable page="effects" unreachable={pipe.unreachable} />
{:else}
	<Workspace
		title={pageTitle('effects')}
		scope="session"
		badge={experimentalBadge(deviceId)}
		subtitle={canSoftware
			? `Let the ${word} run one of its own effects with no CPU use. It won't flow across the desk, and editing desk lighting returns it to uncoil's software effect.`
			: `Let the ${word} run one of its own built-in effects.`}
	>
		<CheckNotice {deviceId} {caps} features={['hw_effects']} {onchecks} />
		<div class="card">
			<div class="cols">
				<OptionList
					label="Effect"
					options={(caps?.hw_effects ?? []).map((e) => ({ value: e, label: LABEL[e] ?? e }))}
					value={name}
					current={runningKind}
					currentLabel="Running now"
					onchange={(v) => (name = v)}
				/>
				<div class="params">
					{#if name === 'static' || name === 'reactive'}
						<GelPicker label="Colour" value={color} onchange={(c) => c && (color = c)} />
					{:else if name === 'breathing' || name === 'starlight'}
						<Segmented
							label="Colours"
							options={[
								{ value: 'random' as const, label: 'Random' },
								{ value: 'one' as const, label: 'One colour' },
								{ value: 'two' as const, label: 'Two colours' }
							]}
							value={colorMode}
							onchange={(v) => (colorMode = v)}
						/>
						{#if colorMode !== 'random'}
							<GelPicker label={colorMode === 'two' ? 'First colour' : 'Colour'} value={color} onchange={(c) => c && (color = c)} />
						{/if}
						{#if colorMode === 'two'}
							<GelPicker label="Second colour" value={color2} onchange={(c) => c && (color2 = c)} />
						{/if}
					{:else if name === 'wave' || name === 'wheel'}
						<Segmented
							label="Direction"
							options={[
								{ value: 'left' as const, label: 'Left' },
								{ value: 'right' as const, label: 'Right' }
							]}
							value={dir}
							onchange={(v) => (dir = v)}
						/>
						<Slider label="Speed" min={10} max={120} bind:value={speed} ends={['Fast', 'Slow']} format={(v) => String(Math.round(v))} hint="40 is the device's default." />
					{:else}
						<p class="note">This effect has no settings.</p>
					{/if}

					<div class="action-group">
						<div class="row">
							<button type="button" class="btn" disabled={busy || !caps || !name} onclick={() => run('session')}>Run for this session</button>
							{#if canSoftware && device?.hw_effect}
								<button type="button" class="btn-quiet" disabled={busy} onclick={() => run('software')}>Back to uncoil's effect</button>
							{/if}
						</div>
						<p class="note">{canSoftware
							? `Temporary — unplugging the ${word} or editing desk lighting on Lighting or Studio returns it to uncoil's software effect.`
							: `Temporary — ends when the ${word} is unplugged.`}</p>
					</div>

					<div class="save-box">
						<div class="save-head">
							<span class="label save-title">Save to device</span>
							<span class="scope-tag">Saved on the device · Works without uncoil</span>
						</div>
						<p class="note">{canSoftware
							? `Writes this effect into the ${word}'s onboard memory so it runs whenever uncoil isn't running. While uncoil is running, reconnecting the ${word} or editing desk lighting returns to uncoil's software effect.`
							: `Writes this effect into the ${word}'s onboard memory so it keeps running without uncoil or after unplugging.`}</p>
						<WriteButton
							label="Save to device (keep without uncoil)"
							summary={saveSummary}
							warning="Saves this effect in the {word}'s onboard memory. uncoil can't read the effect saved there now, so it can't restore it. Save another effect (or Off) to replace it."
							snapshotKey="{deviceId}|hw|{spec}"
							isOpen={openConfirm}
							onopenchange={(open) => (openConfirm = open)}
							disabled={busy || !caps || !name || hwLocked}
							busy={savingOnboard}
							quiet
							onconfirm={() => run('onboard')}
						/>
					</div>

					{#if note}<p class="outcome" class:bad={!note.ok} role="status">{note.text}</p>{/if}
				</div>
			</div>
		</div>
	</Workspace>
{/if}

<style>
	.loading {
		margin: 24px 28px;
		color: var(--color-ink-3);
	}
	.card {
		max-width: 820px;
		padding: 18px;
		border: var(--hair);
		border-radius: var(--radius-lg);
		background: var(--color-surface);
	}
	.card :global(.write:has(.confirm)) {
		width: 100%;
	}
	.cols {
		display: grid;
		grid-template-columns: minmax(0, 0.8fr) minmax(0, 1fr);
		gap: 28px;
		align-items: start;
	}
	.params {
		display: grid;
		gap: 16px;
	}
	.action-group {
		display: grid;
		gap: 8px;
	}
	.row {
		display: flex;
		gap: 8px;
		flex-wrap: wrap;
	}
	.save-box {
		display: grid;
		gap: 8px;
		padding-top: 14px;
		border-top: var(--hair);
	}
	.save-head {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		gap: 6px 10px;
	}
	.save-title {
		color: var(--color-ink-2);
	}
	.scope-tag {
		display: inline-flex;
		align-items: center;
		padding: 1px 7px;
		border: var(--hair);
		border-radius: var(--radius-sm);
		background: var(--color-raised);
		color: var(--color-ink-3);
		font-size: 11px;
		font-weight: 500;
		line-height: 16px;
		white-space: nowrap;
	}
	.note {
		margin: 0;
		color: var(--color-ink-3);
		font-size: 12px;
		line-height: 1.45;
	}
	@container view (max-width: 640px) {
		.cols {
			grid-template-columns: minmax(0, 1fr);
		}
	}
</style>
