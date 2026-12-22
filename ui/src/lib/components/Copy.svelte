<script lang="ts">
	import { copy } from '#lib/copy.js';

	let {
		text,
		label = 'Copy',
		what
	}: {
		text: string;
		label?: string;
		/** What it copies, after the label, where a list has many of them. */
		what?: string;
	} = $props();

	let state: 'idle' | 'copied' | 'failed' = $state('idle');
	let timer: ReturnType<typeof setTimeout> | undefined;

	async function onclick() {
		clearTimeout(timer);
		try {
			await copy(text);
			state = 'copied';
		} catch {
			state = 'failed';
		}
		timer = setTimeout(() => (state = 'idle'), 1500);
	}
</script>

<button
	type="button"
	class="copy"
	class:done={state === 'copied'}
	{onclick}
	title={text}
	aria-label={state === 'idle' && what ? `${label} ${what}` : undefined}
>
	{#if state === 'copied'}Copied{:else if state === 'failed'}Select and copy{:else}{label}{/if}
</button>
<span class="offscreen" aria-live="polite">{state === 'copied' ? 'Copied' : ''}</span>

<style>
	.copy {
		flex: none;
		padding: 0.1rem 0.5rem;
		border: 1px solid var(--border);
		border-radius: var(--radius);
		background: var(--background);
		font-size: 0.8rem;
		color: var(--muted);
		cursor: pointer;
		white-space: nowrap;
	}

	.copy:hover {
		color: var(--text);
		border-color: var(--faint);
	}

	.done {
		color: var(--success);
		border-color: var(--success);
	}
</style>
