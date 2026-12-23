<script lang="ts">
	import type { Part } from '#lib/activity.js';
	import Digest from '#lib/components/Digest.svelte';
	import Name from '#lib/components/Name.svelte';

	let { parts }: { parts: Part[] } = $props();
</script>

{#each parts as part, n (n)}{#if part.kind === 'digest'}<Digest
			digest={part.text}
			href={part.href}
		/>{:else if part.kind === 'name' && part.href}<a href={part.href}>
			<code><Name name={part.text} /></code>
		</a>{:else if part.kind === 'name'}<code>
			<Name name={part.text} />
		</code>{:else}{part.text}{/if}{/each}

<style>
	a {
		text-decoration: underline;
	}

	code {
		overflow-wrap: anywhere;
	}
</style>
