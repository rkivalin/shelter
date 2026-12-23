<script lang="ts">
	import { afterNavigate, goto } from '$app/navigation';
	import { page } from '$app/state';
	import { api, signInPath } from '#lib/api.js';
	import { bannerLines } from '#lib/banner.js';
	import { dialogs } from '#lib/dialogs.svelte.js';
	import { focusContent, focusTitle } from '#lib/focus.js';
	import { sentence } from '#lib/format.js';
	import { currentLink, principalPath, sectionsFor, tokensPath } from '#lib/sections.js';
	import { status } from '#lib/status.svelte.js';
	import type { Principal } from '#lib/types.js';
	import { unsaved } from '#lib/unsaved.js';

	interface Props {
		viewer: Principal | null;
		/** Whether the viewer may list the principals. */
		readsPrincipals: boolean;
		banner: string | null;
	}

	let { viewer, readsPrincipals, banner }: Props = $props();

	let failed = $state<string | null>(null);
	let open = $state(false);
	let menu = $state<HTMLButtonElement>();

	let lines = $derived(banner === null ? null : bannerLines(banner));
	let current = $derived(currentLink(page.url.pathname, viewer));

	// A search as it is typed goes to an address too, and stays on its page.
	afterNavigate(({ type, from, to }) => {
		const left = from?.url.pathname !== to?.url.pathname;
		if (left) {
			failed = null;
		}
		if (left || type !== 'goto') {
			open = false;
		}
	});

	// Escape in a field or a dialog is about that one.
	function onkeydown(event: KeyboardEvent) {
		const field = (event.target as Element).closest('input, select, textarea');
		if (event.key === 'Escape' && open && field === null && dialogs.opened === null) {
			open = false;
			menu?.focus();
		}
	}

	// The address stays as it is: a fragment would be left in it.
	function skip(event: MouseEvent) {
		event.preventDefault();
		focusContent({ preventScroll: true });
	}

	async function signOut() {
		if (!(await unsaved.mayLeave())) {
			return;
		}
		failed = null;
		status.clear();
		try {
			await api(fetch, '/auth/session', { method: 'DELETE' });
		} catch (err) {
			failed = err instanceof Error ? err.message : String(err);
			return;
		}
		await goto('/', { refreshAll: true });
		open = false;
		focusTitle();
		status.say(['Signed out']);
	}
</script>

{#snippet link(href: string, label: string)}
	<a {href} aria-current={current === href ? 'page' : undefined}>{label}</a>
{/snippet}

<svelte:window {onkeydown} />

<header>
	<a class="skip" href="#content" onclick={skip}>Skip to content</a>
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
		<a class="brand" href="/">shelter</a>
		{#if viewer}
			<button
				bind:this={menu}
				type="button"
				class="button menu"
				aria-expanded={open}
				aria-controls="links"
				onclick={() => (open = !open)}
			>
				Menu
			</button>
		{/if}
		<div id="links" class="links" class:folds={viewer !== null} class:open>
			<nav aria-label="Sections">
				{#each sectionsFor(viewer, readsPrincipals) as section (section.href)}
					{@render link(section.href, section.name)}
				{/each}
			</nav>
			{#if viewer}
				{@const own = principalPath(viewer.id)}
				<nav aria-label="Account">
					{@render link(tokensPath(viewer.id), 'Your tokens')}
					<a class="viewer" href={own} aria-current={current === own ? 'page' : undefined}>
						<span class="name" title={viewer.name}>{viewer.name}</span>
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
	</div>
	{#if failed}
		<p class="bar error" role="alert">Signing out failed. {sentence(failed)}</p>
	{/if}
</header>

<style>
	header {
		position: relative;
		border-bottom: 1px solid var(--border);
		background: var(--surface);
	}

	/* Under the header, where it covers none of the links. */
	.skip {
		position: absolute;
		top: 100%;
		left: max(1.25rem, calc((100% - 76rem) / 2 + 1.25rem));
		z-index: 6;
		margin-top: 0.3rem;
		padding: 0.3rem 0.9rem;
		border: 1px solid var(--border);
		border-radius: var(--radius);
		background: var(--background);
	}

	.skip:not(:focus) {
		clip-path: inset(50%);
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
		align-items: center;
		gap: 0.25rem 1.75rem;
		min-height: 3.25rem;
	}

	.brand {
		font-weight: 700;
		font-size: 1.1rem;
		letter-spacing: 0.01em;
		color: var(--text);
	}

	.menu {
		display: none;
		min-height: 1.95rem;
		padding: 0.2rem 0.7rem;
		font-size: 0.93rem;
	}

	.links {
		flex: 1;
		min-width: 0;
		display: flex;
		align-items: center;
		justify-content: space-between;
		gap: 1.1rem;
	}

	nav {
		display: flex;
		align-items: center;
		gap: 1.1rem;
		white-space: nowrap;
	}

	nav:last-child {
		min-width: 0;
	}

	nav > * {
		padding: 0.2rem 0;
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
		display: flex;
		align-items: center;
		gap: 0.4rem;
		min-width: 0;
	}

	.viewer .chip {
		font-weight: 400;
	}

	.name {
		overflow: hidden;
		text-overflow: ellipsis;
	}

	@media (max-width: 800px) {
		.bar {
			flex-wrap: wrap;
			justify-content: space-between;
		}

		.brand,
		.menu {
			margin: 0.65rem 0;
		}

		.menu {
			display: inline-flex;
		}

		.folds {
			display: none;
		}

		.folds.open {
			display: block;
			flex: 0 0 100%;
			padding-bottom: 0.5rem;
		}

		.folds nav {
			display: block;
			white-space: normal;
		}

		.folds nav > * {
			width: 100%;
			padding: 0.55rem 0;
			border-top: 1px solid var(--border);
			text-align: left;
		}

		.folds nav > a {
			display: block;
		}

		.folds nav + nav {
			border-top: 3px solid var(--border);
		}

		.folds nav + nav > :first-child {
			border-top: 0;
		}

		.folds .name {
			overflow-wrap: anywhere;
		}
	}
</style>
