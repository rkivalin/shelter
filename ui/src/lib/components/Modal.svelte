<script lang="ts">
	import type { Snippet } from 'svelte';
	import { onNavigate } from '$app/navigation';
	import { clicks } from '#lib/clicks.js';
	import Words from '#lib/components/Words.svelte';
	import type { Phrase } from '#lib/phrase.js';

	let {
		title,
		shown = true,
		broad = false,
		described = false,
		enters = () => true,
		onleave,
		onsubmit,
		children,
		foot
	}: {
		title: Phrase;
		/** Whether it shows: one that doesn't keeps what was entered, out of reach. */
		shown?: boolean;
		/** Whether it is wide, as for a list or a command. */
		broad?: boolean;
		/** Whether a screen reader reads the whole body when it opens, or the ids of the parts that it reads. */
		described?: boolean | string;
		/** Whether Enter in a field submits. The button does so always. */
		enters?: () => boolean;
		/** Called for Escape and for a click outside, which close nothing by themselves. */
		onleave: () => void;
		/** Called for the button in `foot` that submits, and for Enter in a field. */
		onsubmit: () => void;
		/** The first control in it has the focus when the dialog opens, or else the button that leaves, or the title. */
		children: Snippet;
		/** The buttons: the one that leaves first. */
		foot: Snippet;
	} = $props();

	const id = $props.id();

	let dialog: HTMLDialogElement;
	let heading: HTMLElement;
	let focused: HTMLElement | null = null;
	let pressedOutside = false;

	function first(): HTMLElement {
		const control =
			dialog.querySelector<HTMLElement>('.body :is(input, select, textarea, button):enabled') ??
			dialog.querySelector<HTMLElement>('.foot [type="button"]');
		if (control !== null) {
			return control;
		}
		// Not the button that submits: a second Enter would press it.
		heading.tabIndex = -1;
		return heading;
	}

	$effect(() => {
		if (shown) {
			const next = focused ?? first();
			dialog.showModal();
			clicks.shown(performance.now());
			next.focus();
		} else {
			dialog.close();
		}
	});

	// Another page under it takes the focus.
	onNavigate(() => () => {
		if (shown && !dialog?.contains(document.activeElement)) {
			focused?.focus();
		}
	});

	function onkeydown(event: KeyboardEvent) {
		if (shown && event.key === 'Escape' && !event.isComposing && !event.defaultPrevented) {
			event.preventDefault();
			if (!event.repeat) {
				onleave();
			}
		}
		// The second Enter on the button that opened the dialog comes here.
		if (
			event.key === 'Enter' &&
			(event.target instanceof HTMLInputElement || event.target instanceof HTMLSelectElement) &&
			dialog.contains(event.target) &&
			!enters()
		) {
			event.preventDefault();
		}
	}
</script>

<svelte:window {onkeydown} />

<!-- The keyboard leaves it with Escape. -->
<!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_noninteractive_element_interactions -->
<dialog
	bind:this={dialog}
	class:broad
	closedby="none"
	aria-labelledby={`${id}-title`}
	aria-describedby={described === true ? `${id}-body` : described || undefined}
	oncancel={(event) => event.preventDefault()}
	onfocusin={(event) => {
		if (event.target !== dialog) {
			focused = event.target as HTMLElement;
		}
	}}
	onpointerdown={(event) => (pressedOutside = event.target === dialog)}
	onmousedown={(event) => {
		// It would take the focus out of a dialog that stays.
		if (event.target === dialog) {
			event.preventDefault();
		}
	}}
	onclick={(event) => {
		if (pressedOutside && event.target === dialog) {
			onleave();
		}
	}}
>
	<form
		novalidate
		onsubmit={(event) => {
			event.preventDefault();
			onsubmit();
		}}
	>
		<h2 bind:this={heading} id={`${id}-title`}><Words phrase={title} /></h2>
		<div class="body" id={`${id}-body`}>{@render children()}</div>
		<div class="foot">{@render foot()}</div>
	</form>
</dialog>

<style>
	dialog {
		width: 34rem;
		max-width: calc(100vw - 1.5rem);
		max-height: calc(91dvh - 1.5rem);
		margin: 9dvh auto auto;
		padding: 0;
		overflow: hidden;
		border: 1px solid var(--border);
		border-radius: 10px;
		background: var(--background);
		color: var(--text);
		box-shadow: 0 18px 50px rgb(0 0 0 / 0.3);
	}

	.broad {
		width: 46rem;
	}

	dialog[open] {
		display: flex;
	}

	dialog::backdrop {
		background: rgb(12 18 24 / 0.5);
	}

	form {
		display: flex;
		flex-direction: column;
		width: 100%;
		min-height: 0;
	}

	h2 {
		margin: 0;
		padding: 1.15rem 1.35rem 0.75rem;
		font-size: 1.2rem;
	}

	.body {
		flex: 1 1 auto;
		min-height: 0;
		overflow-y: auto;
		overscroll-behavior: contain;
		padding: 0.15rem 1.35rem 1rem;
	}

	.body > :global(:last-child) {
		margin-bottom: 0;
	}

	.foot {
		display: flex;
		flex-wrap: wrap;
		justify-content: flex-end;
		gap: 0.6rem;
		padding: 0.85rem 1.35rem;
		border-top: 1px solid var(--border);
		background: var(--surface);
	}

	@media (max-width: 640px) {
		dialog {
			max-height: calc(100dvh - 3rem);
			margin-top: 1.5rem;
		}

		h2 {
			padding: 1rem 1rem 0.6rem;
		}

		.body {
			padding: 0.15rem 1rem 1rem;
		}

		.foot {
			padding: 0.75rem 1rem;
		}

		.foot > :global(.button) {
			flex: 1 1 auto;
		}
	}
</style>
