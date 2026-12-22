<script lang="ts">
	import { ApiError } from '#lib/api.js';
	import { sentence } from '#lib/format.js';

	let {
		error,
		entered = true
	}: {
		error: unknown;
		/** Whether something was entered, which a read-only registry leaves in the form. */
		entered?: boolean;
	} = $props();

	// A registry whose database is read-only answers every change with 503:
	// that is how the registry is for now, not what is wrong with the form.
	let readOnly = $derived(error instanceof ApiError && error.status === 503);
	let message = $derived(error instanceof Error ? error.message : String(error));
</script>

{#if readOnly}
	<p class="notice" role="status">
		{sentence(message)}
		{entered ? 'What you entered is still here: try' : 'Try'} again in a while.
	</p>
{:else if message.includes('\n')}
	<div class="error" role="alert"><pre>{message}</pre></div>
{:else}
	<p class="error" role="alert">{sentence(message)}</p>
{/if}

<style>
	pre {
		color: var(--danger);
		white-space: pre-wrap;
		margin: 0.5rem 0;
	}
</style>
