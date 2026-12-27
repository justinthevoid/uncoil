<script lang="ts">
	// A look's swatch: your own desk in small, lit by the look from the same effect code as the desk preview.
	// Without a desk (the engine isn't running) it is the plain effect swatch.
	import EffectSwatch from '#lib/components/EffectSwatch.svelte';
	import { deskInputs, frameWith } from '#lib/effect.ts';
	import { onTick } from '#lib/ticker.ts';
	import type { DeskDevice, LookLighting, PreviewPress } from '#lib/types.ts';

	let { look, desk }: { look: LookLighting; desk: DeskDevice[] } = $props();

	let canvas: HTMLCanvasElement | undefined = $state();
	const light = $derived($state.snapshot(look) as LookLighting);
	const plain = $derived(light.effect.kind === 'studio' ? (light.effect.layers[0]?.effect ?? { kind: 'off' as const }) : light.effect);
	const keys = $derived(desk.flatMap((d) => d.shapes.filter((s) => s.is_key)));
	const box = $derived({
		x: Math.min(...desk.map((d) => d.x)),
		y: Math.min(...desk.map((d) => d.y)),
		r: Math.max(...desk.map((d) => d.x + d.w)),
		b: Math.max(...desk.map((d) => d.y + d.h))
	});
	let presses: PreviewPress[] = [];
	let nextPress = 0;

	function draw(t: number) {
		const cv = canvas;
		const g = cv?.getContext('2d');
		if (!cv || !g || !cv.clientWidth || !cv.clientHeight) return;
		const dpr = Math.min(devicePixelRatio || 1, 2);
		const [w, h] = [Math.round(cv.clientWidth * dpr), Math.round(cv.clientHeight * dpr)];
		if (cv.width !== w || cv.height !== h) [cv.width, cv.height] = [w, h];
		presses = presses.filter((p) => t - p.t < 3);
		if (t >= nextPress && keys.length) {
			const k = keys[Math.floor(Math.random() * keys.length)];
			presses.push({ x: k.x, y: k.y, t });
			nextPress = t + 0.35 + Math.random() * 0.45;
		}
		const audio = Math.max(0, Math.min(1, 0.5 + 0.3 * Math.sin(t * 2.3) + 0.15 * Math.sin(t * 7.1)));
		const at = frameWith(light.effect, t, light.saturation, light.brightness, deskInputs(desk, presses, audio));
		g.fillStyle = '#141312';
		g.fillRect(0, 0, w, h);
		const pad = 6 * dpr;
		const k = Math.min((w - 2 * pad) / (box.r - box.x), (h - 2 * pad) / (box.b - box.y));
		const [ox, oy] = [(w - k * (box.r - box.x)) / 2 - k * box.x, (h - k * (box.b - box.y)) / 2 - k * box.y];
		for (const d of desk) {
			for (const s of d.shapes) {
				const [r, gr, b] = at(d.id, s.name, s.x, s.y);
				g.fillStyle = `rgb(${r} ${gr} ${b})`;
				// a shape's x and y are its centre; small lights stay visible
				const [sw, sh] = [Math.max(k * s.w * 0.86, 1.5 * dpr), Math.max(k * s.h * 0.86, 1.5 * dpr)];
				g.fillRect(ox + k * s.x - sw / 2, oy + k * s.y - sh / 2, sw, sh);
			}
		}
	}

	// Only swatches on screen take the clock.
	$effect(() => {
		const cv = canvas;
		if (!cv) return;
		let stop: (() => void) | null = null;
		const io = new IntersectionObserver(([e]) => {
			if (e.isIntersecting) stop ??= onTick(draw);
			else {
				stop?.();
				stop = null;
			}
		});
		io.observe(cv);
		return () => {
			io.disconnect();
			stop?.();
		};
	});
	// With reduced motion the clock stands still: show a change anyway.
	$effect(() => {
		draw(6);
	});
</script>

{#if desk.length}
	<canvas bind:this={canvas} aria-hidden="true"></canvas>
{:else}
	<EffectSwatch effect={plain} />
{/if}

<style>
	canvas {
		display: block;
		width: 100%;
		height: 100%;
		border-radius: var(--radius-sm);
	}
</style>
