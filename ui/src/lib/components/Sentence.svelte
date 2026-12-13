<script lang="ts">
	import type { Part } from '#lib/activity.js';

	let { parts }: { parts: Part[] } = $props();
</script>

{#each parts as part, n (n)}{#if part.kind === 'digest'}<code class="digest" title={part.title}>
			{part.text}
		</code>{:else if part.kind === 'name' && part.href}<a href={part.href} title={part.title}>
			<code>{part.text}</code>
		</a>{:else if part.kind === 'name'}<code title={part.title}>
			{part.text}
		</code>{:else}{part.text}{/if}{/each}

<style>
	code {
		overflow-wrap: anywhere;
	}

	.digest {
		color: var(--muted);
	}
</style>
