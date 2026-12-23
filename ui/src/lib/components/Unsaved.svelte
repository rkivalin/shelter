<script lang="ts">
	import { tick } from 'svelte';
	import { beforeNavigate, goto, type BeforeNavigate } from '$app/navigation';
	import Leave from '#lib/components/Leave.svelte';
	import Looking from '#lib/components/Looking.svelte';
	import Problem from '#lib/components/Problem.svelte';
	import { dialogs } from '#lib/dialogs.svelte.js';
	import { unsaved } from '#lib/unsaved.js';

	let {
		wrong,
		failed,
		looking,
		action,
		text,
		ondiscard,
		onleave
	}: {
		/** How many fields are to correct. */
		wrong: number;
		/** Why the changes couldn't be sent, or `null`. */
		failed: unknown;
		/** Whether the page looks up what the changes do, before it saves them. */
		looking: boolean;
		/** The name of the action that saves, on the button that submits the form that this is in. */
		action: string;
		/** What leaving the page loses, in a sentence, for the question that asks before it. */
		text: string;
		/** Discards the changes, for the press of `button`. */
		ondiscard: (button: HTMLButtonElement) => void;
		/** Discards the changes before the page is left. This has to go with them. */
		onleave: () => void;
	} = $props();

	let bar: HTMLElement;
	let height = $state(0);

	let answer: ((leaves: boolean) => void) | null = null;

	async function stay() {
		answer?.(false);
		answer = null;
		await dialogs.close();
	}

	async function leave() {
		await dialogs.close();
		onleave();
		await tick();
		answer?.(true);
		answer = null;
	}

	function ask(): Promise<boolean> {
		return new Promise((resolve) => {
			answer = resolve;
			const at = document.activeElement as HTMLElement;
			dialogs.open(Leave, { text, onstay: stay, onleave: leave }, at);
		});
	}

	$effect(() => unsaved.register(ask));

	/** Whether the link that was followed leaves the page where it is, as one to another tab does. */
	function keepsPlace(navigation: BeforeNavigate): boolean {
		return (
			navigation.type === 'link' &&
			(navigation.event.target as Element).closest('[data-sveltekit-reset="false"]') !== null
		);
	}

	async function askThenGo(navigation: BeforeNavigate) {
		if (!(await ask()) || navigation.to === null) {
			return;
		}
		if (navigation.type === 'popstate') {
			history.go(navigation.delta);
		} else if (navigation.willUnload) {
			location.href = navigation.to.url.href;
		} else {
			await goto(navigation.to.url, { reset: !keepsPlace(navigation) });
		}
	}

	// The action of a dialog that leads to another page, such as one that
	// deletes what the changes are to, isn't asked about.
	beforeNavigate((navigation) => {
		if (navigation.type === 'leave') {
			navigation.cancel();
		} else if (answer !== null) {
			navigation.cancel();
			stay();
		} else if (
			dialogs.opened === null &&
			(navigation.willUnload || navigation.to?.url.pathname !== navigation.from?.url.pathname)
		) {
			navigation.cancel();
			askThenGo(navigation);
		}
	});

	// The page can scroll as far as the bar is high, so that nothing stays
	// under it, and the control that has the focus comes out from under it.
	$effect(() => {
		document.body.style.paddingBottom = `${height}px`;
		document.documentElement.style.scrollPaddingBottom = `calc(${height}px + 1rem)`;
		const at = document.activeElement;
		if (bar.parentElement?.contains(at) && !bar.contains(at)) {
			(at?.closest('.field') ?? at)?.scrollIntoView({ block: 'nearest' });
		}
		return () => {
			document.body.style.paddingBottom = '';
			document.documentElement.style.scrollPaddingBottom = '';
		};
	});
</script>

<div class="bar" bind:this={bar} bind:offsetHeight={height}>
	<div class="width">
		{#key failed}
			{#if failed}<Problem error={failed} />{/if}
		{/key}
		<div class="row">
			<span role="status">
				<strong>Not saved</strong>
				{#if looking}
					· looking up what goes…
				{:else if wrong > 0}
					<span class="error">· {wrong} {wrong === 1 ? 'field' : 'fields'} to correct</span>
				{/if}
			</span>
			<div class="buttons">
				<button type="button" class="button" onclick={(event) => ondiscard(event.currentTarget)}>
					Discard changes
				</button>
				<button type="submit" class="button primary" aria-disabled={looking}>
					<Looking label={action} {looking} />
				</button>
			</div>
		</div>
	</div>
</div>

<style>
	.bar {
		position: fixed;
		right: 0;
		bottom: 0;
		left: 0;
		z-index: 6;
		border-top: 1px solid var(--border);
		background: var(--surface);
		box-shadow: 0 -4px 14px rgb(0 0 0 / 0.08);
	}

	.width {
		max-width: 76rem;
		margin: 0 auto;
		padding: 0.75rem 1.25rem;
	}

	.width > :global(:is(.error, .notice)) {
		margin: 0 0 0.6rem;
	}

	.row,
	.buttons {
		display: flex;
		align-items: center;
		gap: 0.4rem 0.75rem;
	}

	.row {
		flex-wrap: wrap;
		justify-content: space-between;
	}

	@media (max-width: 640px) {
		.buttons {
			flex: 1 1 100%;
		}

		.buttons .button {
			flex: 1 1 auto;
			padding-right: 0.5rem;
			padding-left: 0.5rem;
		}
	}
</style>
