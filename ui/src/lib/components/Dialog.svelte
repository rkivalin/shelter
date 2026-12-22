<script lang="ts">
	import { onMount, tick, type Snippet } from 'svelte';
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
		locked = false,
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
		/** Whether only the button of the action closes it, as for what shows once. */
		locked?: boolean;
		/**
		 * Runs the action. The dialog stays when it gives `null`, having marked
		 * the fields that are wrong, and when it throws, which shows at the top.
		 */
		submit: () => Promise<Done | null>;
		/** The body. Each control in it has a `name`, which tells whether something was entered. */
		children: Snippet;
	} = $props();

	let top = $state<HTMLElement>();
	let working = $state(false);
	let failed = $state.raw<unknown>(null);

	let leaving = $state(false);
	let untouched = $state('');

	function values(): string {
		const form = top?.closest('form');
		return form ? JSON.stringify([...new FormData(form)]) : untouched;
	}

	function touched(): boolean {
		return values() !== untouched;
	}

	onMount(() => {
		untouched = values();
	});

	function cancel() {
		if (!working) {
			dialogs.close();
		}
	}

	function leave() {
		if (leaving) {
			leaving = false;
		} else if (locked || working) {
			return;
		} else if (touched()) {
			leaving = true;
		} else {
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
			const done = await submit();
			if (done === null) {
				await tick();
				const wrong = top?.closest('form')?.querySelector<HTMLElement>('[aria-invalid="true"]');
				wrong?.focus({ preventScroll: true });
				wrong?.closest('.field')?.scrollIntoView({ block: 'nearest' });
			} else {
				await dialogs.finish(done);
			}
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
		} else if (navigation.type === 'leave' && (locked || touched())) {
			navigation.cancel();
		}
	});

	onNavigate(({ from, to }) => {
		if (from?.url.pathname !== to?.url.pathname) {
			dialogs.opened = null;
		}
	});
</script>

<Modal {title} {broad} {described} shown={!leaving} enters={touched} onleave={leave} {onsubmit}>
	<div class="top" bind:this={top}>
		{#if failed}<Problem error={failed} entered={touched()} />{/if}
	</div>
	{@render children()}
	{#snippet foot()}
		{#if !locked}
			<button type="button" class="button" onclick={cancel} aria-disabled={working}>Cancel</button>
		{/if}
		<button type="submit" class={['button', danger ? 'danger' : 'primary']} aria-disabled={working}>
			{action}
		</button>
	{/snippet}
</Modal>

{#if leaving}
	<Modal title={['Leave without saving?']} described onleave={leave} onsubmit={cancel}>
		<p>What you entered in the form isn't saved.</p>
		{#snippet foot()}
			<button type="button" class="button" onclick={leave}>Stay</button>
			<button type="submit" class="button">Discard and leave</button>
		{/snippet}
	</Modal>
{/if}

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
