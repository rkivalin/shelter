<script lang="ts">
	import { onMount, tick, type Snippet } from 'svelte';
	import { beforeNavigate, onNavigate, type BeforeNavigate } from '$app/navigation';
	import Leave from '#lib/components/Leave.svelte';
	import Modal from '#lib/components/Modal.svelte';
	import Problem from '#lib/components/Problem.svelte';
	import { dialogs, type Done } from '#lib/dialogs.svelte.js';
	import { focusWrong } from '#lib/focus.js';
	import { goOn } from '#lib/go-on.js';
	import type { Phrase } from '#lib/phrase.js';
	import { status } from '#lib/status.svelte.js';

	let {
		title,
		action,
		danger = false,
		broad = false,
		described = false,
		locked = false,
		lost = "What you entered in the form isn't saved.",
		submit,
		children
	}: {
		title: Phrase;
		/** The name of the action, on the button that runs it. A dialog without one only shows something. */
		action?: string;
		/** Whether the action can't be undone. */
		danger?: boolean;
		/** Whether the dialog is wide, as for a list or a command. */
		broad?: boolean;
		/** Whether a screen reader reads the whole body when it opens, as for a question, or the ids of the parts that it reads. */
		described?: boolean | string;
		/** Whether only the button of the action closes it, as for what shows once. */
		locked?: boolean;
		/** What leaving loses, in a sentence, for the question that asks before it. */
		lost?: string;
		/**
		 * Runs the action. The dialog stays when it gives `null`, having marked
		 * the fields that are wrong, and when it throws, which shows at the top.
		 */
		submit?: () => Promise<Done | null>;
		/** The body. Each control in it has a `name`, which tells whether something was entered. */
		children: Snippet;
	} = $props();

	let top = $state<HTMLElement>();
	let working = $state(false);
	/** Whether what the action does isn't known yet. */
	let running = false;
	let failed = $state.raw<unknown>(null);

	let leaving = $state(false);
	/** The way out of the page that a locked dialog asks about. */
	let way: BeforeNavigate | null = null;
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

	async function discard() {
		await dialogs.close();
		if (way !== null) {
			await goOn(way);
		}
	}

	async function onsubmit() {
		if (working || submit === undefined) {
			return;
		}
		working = true;
		failed = null;
		status.clear();
		try {
			running = true;
			const done = await submit().finally(() => (running = false));
			if (done === null) {
				const form = top?.closest('form');
				if (form) {
					await focusWrong(form);
				}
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

	// Back leaves the dialog as Escape does, and not the page under it. A
	// locked one can only be left with the page.
	beforeNavigate((navigation) => {
		if (navigation.type === 'leave') {
			if (locked || touched()) {
				navigation.cancel();
			}
		} else if (navigation.type === 'popstate' || (locked && !working)) {
			navigation.cancel();
			if (locked && !working && !leaving) {
				way = navigation;
				leaving = true;
			} else {
				leave();
			}
		}
	});

	// A page that was on its way before the dialog opened takes it away, but not
	// what shows once, nor what the action has yet to say.
	onNavigate(({ from, to }) => {
		if (!locked && !running && from?.url.pathname !== to?.url.pathname) {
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
			<button type="button" class="button" onclick={cancel} aria-disabled={working}>
				{action === undefined ? 'Close' : 'Cancel'}
			</button>
		{/if}
		{#if action !== undefined}
			<button
				type="submit"
				class={['button', danger ? 'danger' : 'primary']}
				aria-disabled={working}
			>
				{action}
			</button>
		{/if}
	{/snippet}
</Modal>

{#if leaving}
	<Leave text={lost} onstay={leave} onleave={discard} />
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
