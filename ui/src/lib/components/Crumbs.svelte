<script lang="ts">
	import type { Crumb } from '#lib/crumbs.js';
	import { pieces } from '#lib/phrase.js';

	let { crumbs }: { crumbs: readonly Crumb[] } = $props();
</script>

{#snippet broken(name: string)}
	{#each pieces(name) as piece, n (n)}{#if n > 0}<wbr />{/if}{piece}{/each}
{/snippet}

<nav aria-label="Where this page is">
	<ol>
		{#each crumbs as crumb, n (n)}
			<li>
				{#if crumb.href === null}
					<span class:mono={crumb.code}>{@render broken(crumb.name)}</span>
				{:else}
					<a class:mono={crumb.code} href={crumb.href}>{@render broken(crumb.name)}</a>
				{/if}
			</li>
		{/each}
	</ol>
</nav>

<style>
	nav {
		margin-bottom: 0.35rem;
		font-size: 0.9rem;
		color: var(--muted);
	}

	ol {
		display: flex;
		flex-wrap: wrap;
		gap: 0 0.45rem;
		margin: 0;
		padding: 0;
		list-style: none;
	}

	li {
		min-width: 0;
		overflow-wrap: break-word;
	}

	li + li::before {
		content: '›';
		content: '›' / '';
		margin-right: 0.45rem;
		color: var(--faint);
	}

	a {
		text-decoration: underline;
	}
</style>
