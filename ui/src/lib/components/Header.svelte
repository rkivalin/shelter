<script lang="ts">
	import { goto } from '$app/navigation';
	import { page } from '$app/state';
	import { api, signInPath } from '#lib/api.js';
	import { bannerLines } from '#lib/banner.js';
	import { focusTitle } from '#lib/focus.js';
	import { sentence } from '#lib/format.js';
	import { OWN_TOKENS, currentLink, principalPath, sectionsFor } from '#lib/sections.js';
	import { status } from '#lib/status.svelte.js';
	import type { Principal } from '#lib/types.js';

	interface Props {
		viewer: Principal | null;
		/** Whether the viewer may list the principals. */
		readsPrincipals: boolean;
		banner: string | null;
	}

	let { viewer, readsPrincipals, banner }: Props = $props();

	let failed = $state<string | null>(null);

	let lines = $derived(banner === null ? null : bannerLines(banner));
	let current = $derived(currentLink(page.url.pathname, viewer));

	async function signOut() {
		failed = null;
		status.clear();
		try {
			await api(fetch, '/auth/session', { method: 'DELETE' });
		} catch (err) {
			failed = err instanceof Error ? err.message : String(err);
			return;
		}
		await goto('/', { refreshAll: true });
		focusTitle();
		status.say(['Signed out']);
	}
</script>

{#snippet link(href: string, label: string)}
	<a {href} aria-current={current === href ? 'page' : undefined}>{label}</a>
{/snippet}

<header>
	{#if lines}
		<aside class="banner" aria-label="Notice">
			<p>
				{#each lines as line, index (index)}
					{#if index > 0}<br />{/if}
					{#each line as piece, at (at)}
						{#if piece.href}<a href={piece.href}>{piece.text}</a>{:else}{piece.text}{/if}
					{/each}
				{/each}
			</p>
		</aside>
	{/if}
	<div class="bar">
		<div class="start">
			<a class="brand" href="/">shelter</a>
			<nav aria-label="Sections">
				{#each sectionsFor(viewer, readsPrincipals) as section (section.href)}
					{@render link(section.href, section.name)}
				{/each}
			</nav>
		</div>
		{#if viewer}
			{@const own = principalPath(viewer.id)}
			<nav aria-label="Account">
				{@render link(OWN_TOKENS, 'Your tokens')}
				<a class="viewer" href={own} aria-current={current === own ? 'page' : undefined}>
					{viewer.name}
					{#if viewer.admin}<span class="chip">admin</span>{/if}
				</a>
				<button type="button" class="link" onclick={signOut}>Sign out</button>
			</nav>
		{:else if page.url.pathname !== '/sign-in'}
			<nav aria-label="Account">
				<a href={signInPath(page.url)}>Sign in</a>
			</nav>
		{/if}
	</div>
	{#if failed}
		<p class="bar error" role="alert">Signing out failed. {sentence(failed)}</p>
	{/if}
</header>

<style>
	header {
		border-bottom: 1px solid var(--border);
		background: var(--surface);
	}

	.bar,
	.banner p {
		width: 100%;
		max-width: 76rem;
		margin: 0 auto;
		padding: 0 1.25rem;
	}

	.banner {
		background: var(--accent);
		color: var(--accent-text);
	}

	.banner p {
		padding-top: 0.5rem;
		padding-bottom: 0.5rem;
		overflow-wrap: anywhere;
	}

	.banner a {
		color: inherit;
		text-decoration: underline;
	}

	.bar {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		justify-content: space-between;
		gap: 0.25rem 1rem;
		min-height: 3.25rem;
		padding-top: 0.5rem;
		padding-bottom: 0.5rem;
	}

	.start {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		gap: 0.25rem 1.75rem;
	}

	.brand {
		font-weight: 700;
		font-size: 1.1rem;
		letter-spacing: 0.01em;
		color: var(--text);
	}

	nav {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		gap: 0.25rem 1.1rem;
	}

	nav a {
		color: var(--muted);
	}

	nav a:hover {
		color: var(--text);
		text-decoration: none;
	}

	nav a[aria-current] {
		color: var(--text);
		font-weight: 600;
	}

	.viewer {
		display: inline-flex;
		align-items: center;
		gap: 0.4rem;
	}

	.viewer .chip {
		font-weight: 400;
	}
</style>
