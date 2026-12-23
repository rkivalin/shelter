<script lang="ts">
	import Dialog from '#lib/components/Dialog.svelte';
	import Words from '#lib/components/Words.svelte';
	import { beforeDeleting } from '#lib/namespaces.js';
	import { namespaceNamed } from '#lib/phrase.js';

	let {
		prefix,
		repositories,
		total
	}: {
		/** The prefix of the namespace, which can't be deleted. */
		prefix: string;
		/** The names of the first of its repositories. */
		repositories: readonly string[];
		/** How many it has. */
		total: number;
	} = $props();

	const id = $props.id();

	let unlisted = $derived(total - repositories.length);
</script>

<Dialog
	title={['The namespace ', namespaceNamed(prefix), " can't be deleted"]}
	described={`${id}-why ${id}-first`}
>
	<p id={`${id}-why`}>
		{total === 1 ? 'This repository' : `These ${total} repositories`} would then belong to no namespace:
	</p>
	<ul>
		{#each repositories as name (name)}
			<li><Words phrase={[{ name, code: true }]} /></li>
		{/each}
		{#if unlisted > 0}
			<li class="muted">and {unlisted} more</li>
		{/if}
	</ul>
	<p id={`${id}-first`}>{beforeDeleting(prefix, total)}</p>
</Dialog>

<style>
	ul {
		margin: 0.75rem 0;
		padding: 0;
		border: 1px solid var(--border);
		border-radius: var(--radius);
		list-style: none;
	}

	li {
		padding: 0.4rem 0.75rem;
	}

	li + li {
		border-top: 1px solid var(--border);
	}
</style>
