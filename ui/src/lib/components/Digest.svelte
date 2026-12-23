<script lang="ts">
	import Copy from '#lib/components/Copy.svelte';
	import { shortDigest } from '#lib/format.js';

	let {
		digest,
		href
	}: {
		digest: string;
		/** The page that shows the whole digest. Without one, a press shows it in place. */
		href?: string;
	} = $props();

	let whole = $state(false);
</script>

{#if href}<a {href} title={digest}><code>{shortDigest(digest)}</code></a>{:else}{#if whole}<code>
			{digest}
		</code>{' '}{/if}<button
		type="button"
		class={whole ? 'less' : 'link'}
		title={whole ? undefined : digest}
		aria-expanded={whole}
		aria-label={whole ? 'Shorten the digest' : undefined}
		onclick={() => (whole = !whole)}
	>
		{#if whole}Shorten{:else}<code>{shortDigest(digest)}…</code>{/if}
	</button>{#if whole}{' '}<Copy text={digest} what="the digest" />{/if}{/if}

<style>
	a {
		text-decoration: underline;
	}

	.link {
		text-align: left;
		color: var(--muted);
		text-decoration: underline dotted;
		text-underline-offset: 0.2em;
	}

	.link:hover {
		color: var(--text);
	}

	code {
		overflow-wrap: anywhere;
	}

	.less {
		padding: 0.1rem 0.5rem;
		border: 1px solid var(--border);
		border-radius: var(--radius);
		background: var(--background);
		font-size: 0.8rem;
		color: var(--muted);
		cursor: pointer;
	}

	.less:hover {
		color: var(--text);
		border-color: var(--faint);
	}
</style>
