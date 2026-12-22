<script lang="ts">
	import '../app.css';
	import { goto } from '$app/navigation';
	import { page } from '$app/state';
	import { api, signInPath } from '#lib/api.js';
	import { bannerLines } from '#lib/banner.js';
	import Presses from '#lib/components/Presses.svelte';
	import StatusLine from '#lib/components/StatusLine.svelte';
	import { dialogs } from '#lib/dialogs.svelte.js';
	import { focusTitle } from '#lib/focus.js';
	import { sentence } from '#lib/format.js';
	import { status } from '#lib/status.svelte.js';
	import type { LayoutProps } from './$types';

	let { data, children }: LayoutProps = $props();

	let failed = $state<string | null>(null);

	let banner = $derived(data.banner === null ? null : bannerLines(data.banner));

	let sections = $derived([
		{ path: '/', label: 'Repositories', shown: true },
		{ path: '/activity', label: 'Activity', shown: data.viewer !== null },
		{ path: '/namespaces', label: 'Namespaces', shown: data.viewer !== null },
		{ path: '/principals', label: 'Principals', shown: data.viewer?.admin === true },
		{ path: '/tokens', label: 'Tokens', shown: data.viewer !== null }
	]);

	function current(path: string): boolean {
		const at = page.url.pathname;
		if (path === '/') {
			return at === '/' || at.startsWith('/repositories/');
		}
		return at === path || at.startsWith(`${path}/`);
	}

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

<header>
	{#if banner}
		<aside class="banner" aria-label="Notice">
			<p>
				{#each banner as line, index (index)}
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
			<nav class="sections" aria-label="Sections">
				{#each sections.filter((section) => section.shown) as section (section.path)}
					<a href={section.path} aria-current={current(section.path) ? 'page' : undefined}>
						{section.label}
					</a>
				{/each}
			</nav>
		</div>
		<nav aria-label="Account">
			{#if data.viewer}
				<a
					class="viewer"
					href={`/principals/${data.viewer.id}`}
					title="Your grants and tokens"
					aria-current={page.url.pathname === `/principals/${data.viewer.id}` ? 'page' : undefined}
				>
					{data.viewer.name}
					{#if data.viewer.admin}<span class="chip">admin</span>{/if}
				</a>
				<button type="button" class="link" onclick={signOut}>Sign out</button>
			{:else if page.url.pathname !== '/sign-in'}
				<a href={signInPath(page.url)}>Sign in</a>
			{/if}
		</nav>
	</div>
	{#if failed}
		<p class="bar error" role="alert">Signing out failed. {sentence(failed)}</p>
	{/if}
</header>

<StatusLine />

<main>
	{@render children()}
</main>

<Presses />

{#key dialogs.opened}
	{#if dialogs.opened}
		{@const Opened = dialogs.opened.component}
		<Opened {...dialogs.opened.props} />
	{/if}
{/key}

<style>
	header {
		border-bottom: 1px solid var(--border);
		background: var(--surface);
	}

	.bar,
	.banner p,
	main {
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
		gap: 0.25rem 1rem;
	}

	.sections a {
		color: var(--muted);
	}

	.sections a[aria-current='page'] {
		color: var(--text);
		font-weight: 600;
	}

	.viewer {
		display: inline-flex;
		align-items: center;
		gap: 0.4rem;
		color: var(--muted);
	}

	.viewer:hover,
	.viewer[aria-current='page'] {
		color: var(--text);
		text-decoration: none;
	}

	main {
		flex: 1;
		padding-top: 0.3rem;
		padding-bottom: 3rem;
	}
</style>
