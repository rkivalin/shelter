<script lang="ts">
	import { afterNavigate, beforeNavigate } from '$app/navigation';
	import Words from '#lib/components/Words.svelte';
	import { focusTitle } from '#lib/focus.js';
	import { status } from '#lib/status.svelte.js';

	beforeNavigate(() => status.leaving());
	afterNavigate(({ from, to }) => status.moved(from?.url.pathname, to?.url.pathname));

	function dismiss() {
		status.clear();
		focusTitle({ preventScroll: true });
	}
</script>

<div class="band">
	<div class="line" class:shown={status.said !== null}>
		<span role="status">
			{#if status.said}<Words phrase={status.said} />{/if}
		</span>
		{#if status.said}
			<button type="button" onclick={dismiss} aria-label="Dismiss the message">×</button>
		{/if}
	</div>
</div>

<style>
	/* The height is always there, and a message that takes more lines lies
	   over the page: nothing moves when one comes or goes. */
	.band {
		position: sticky;
		top: 0;
		z-index: 5;
		width: 100%;
		max-width: 76rem;
		height: 2.6rem;
		margin: 0 auto;
		padding: 0.3rem 1.25rem 0;
		pointer-events: none;
	}

	.line {
		display: flex;
		align-items: flex-start;
		justify-content: space-between;
		gap: 0.75rem;
		width: fit-content;
		max-width: 100%;
	}

	.shown {
		padding: 0.2rem 0.4rem 0.2rem 0.75rem;
		border: 1px solid var(--border);
		border-left: 3px solid var(--success);
		border-radius: var(--radius);
		background: var(--surface);
		pointer-events: auto;
	}

	span {
		min-width: 0;
	}

	button {
		flex: none;
		width: 1.6rem;
		height: 1.6rem;
		padding: 0;
		border: 0;
		background: none;
		color: var(--muted);
		cursor: pointer;
		font-size: 1.2rem;
		line-height: 1;
	}

	button:hover {
		color: var(--text);
	}

	@media (max-width: 640px) {
		.line {
			width: 100%;
		}
	}
</style>
