<script lang="ts">
	import { tick, type Snippet } from 'svelte';
	import { beforeNavigate, onNavigate } from '$app/navigation';
	import Modal from '#lib/components/Modal.svelte';
	import Problem from '#lib/components/Problem.svelte';
	import { dialogs, type Done } from '#lib/dialogs.svelte.js';
	import type { Phrase } from '#lib/phrase.js';
	import { status } from '#lib/status.svelte.js';

	let {
		title,
		action,
		danger = false,
		broad = false,
		described = false,
		submit,
		children
	}: {
		title: Phrase;
		/** The name of the action, on the button that runs it. */
		action: string;
		/** Whether the action can't be undone. */
		danger?: boolean;
		/** Whether the dialog is wide, as for a list or a command. */
		broad?: boolean;
		/** Whether a screen reader reads the whole body when it opens, as for a question. */
		described?: boolean;
		/** Runs the action. What it throws shows at the top of the dialog, which then stays. */
		submit: () => Promise<Done>;
		children: Snippet;
	} = $props();

	let top = $state<HTMLElement>();
	let working = $state(false);
	let failed = $state.raw<unknown>(null);

	function leave() {
		if (!working) {
			dialogs.close();
		}
	}

	async function onsubmit() {
		if (working) {
			return;
		}
		working = true;
		failed = null;
		status.clear();
		try {
			await dialogs.finish(await submit());
		} catch (err) {
			failed = err;
			await tick();
			top?.scrollIntoView();
		} finally {
			working = false;
		}
	}

	// Back leaves the dialog as Escape does, and not the page under it.
	beforeNavigate((navigation) => {
		if (navigation.type === 'popstate') {
			navigation.cancel();
			leave();
		}
	});

	onNavigate(({ from, to }) => {
		if (from?.url.pathname !== to?.url.pathname) {
			dialogs.opened = null;
		}
	});
</script>

<Modal {title} {broad} {described} onleave={leave} {onsubmit}>
	<div class="top" bind:this={top}>
		{#if failed}<Problem error={failed} entered={false} />{/if}
	</div>
	{@render children()}
	{#snippet foot()}
		<button type="button" class="button" onclick={leave} aria-disabled={working}>Cancel</button>
		<button type="submit" class={['button', danger ? 'danger' : 'primary']} aria-disabled={working}>
			{action}
		</button>
	{/snippet}
</Modal>

<style>
	.top > :global(.error),
	.top > :global(.notice) {
		margin: 0 0 1rem;
	}

	.top > :global(p.error) {
		padding: 0.5rem 0.75rem;
		border: 1px solid var(--danger);
		border-left-width: 3px;
		border-radius: var(--radius);
	}
</style>
