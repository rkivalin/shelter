<script lang="ts">
	import { afterNavigate } from '$app/navigation';
	import { page } from '$app/state';
	import { focusHeading } from '#lib/focus.js';
	import type { Tab } from '#lib/namespaces.js';

	let {
		label,
		tabs
	}: {
		/** What the tabs are the parts of, for a screen reader. */
		label: string;
		tabs: readonly Tab[];
	} = $props();

	// The focus stays on the tab that was pressed. Back, or a link in a tab,
	// may take away what had it.
	afterNavigate(({ from, to }) => {
		const changed = from?.url.pathname !== to?.url.pathname;
		const within = tabs.some(({ href }) => href === from?.url.pathname);
		if (changed && within && document.activeElement === document.body) {
			focusHeading();
		}
	});
</script>

<nav aria-label={label} data-sveltekit-reset="false">
	{#each tabs as { name, href } (href)}
		<a {href} aria-current={page.url.pathname === href ? 'page' : undefined}>{name}</a>
	{/each}
</nav>

<style>
	nav {
		display: flex;
		flex-wrap: wrap;
		gap: 0 1.5rem;
		margin-top: 1.25rem;
		border-bottom: 1px solid var(--border);
	}

	a {
		margin-bottom: -1px;
		padding: 0.45rem 0;
		border-bottom: 2px solid transparent;
		color: var(--muted);
	}

	a:hover {
		border-color: var(--border);
		color: var(--text);
		text-decoration: none;
	}

	a[aria-current] {
		border-color: var(--accent);
		font-weight: 600;
		color: var(--text);
	}

	@media (max-width: 640px) {
		nav {
			gap: 0 1.15rem;
		}
	}
</style>
