<script lang="ts">
	import { tick } from 'svelte';

	let {
		label,
		question,
		confirm = label,
		danger = false,
		disabled = false,
		onconfirm
	}: {
		/** What the button says. */
		label: string;
		/** What it asks before it does it. */
		question: string;
		/** What the button that does it says. */
		confirm?: string;
		danger?: boolean;
		disabled?: boolean;
		onconfirm: () => unknown;
	} = $props();

	let asking = $state(false);
	let working = $state(false);
	let cancel = $state<HTMLButtonElement>();
	let start = $state<HTMLButtonElement>();

	async function ask() {
		asking = true;
		await tick();
		cancel?.focus();
	}

	async function back() {
		asking = false;
		await tick();
		start?.focus();
	}

	async function proceed() {
		working = true;
		try {
			await onconfirm();
		} finally {
			working = false;
			asking = false;
		}
	}

	function onkeydown(event: KeyboardEvent) {
		if (event.key === 'Escape' && !working) {
			back();
		}
	}
</script>

{#if asking}
	<span class="ask" role="group" aria-label={label}>
		<span class="question">{question}</span>
		<span class="answers">
			<button
				type="button"
				class="button"
				class:danger
				onclick={proceed}
				{onkeydown}
				disabled={working}
			>
				{working ? 'Working…' : confirm}
			</button>
			<button
				type="button"
				class="button"
				bind:this={cancel}
				onclick={back}
				{onkeydown}
				disabled={working}
			>
				Cancel
			</button>
		</span>
	</span>
{:else}
	<button type="button" class="button" class:danger bind:this={start} onclick={ask} {disabled}>
		{label}
	</button>
{/if}

<style>
	.ask {
		display: inline-flex;
		flex-wrap: wrap;
		align-items: center;
		gap: 0.5rem 0.75rem;
	}

	.question {
		min-width: 12rem;
		max-width: 36rem;
	}

	.answers {
		display: inline-flex;
		gap: 0.5rem;
	}
</style>
