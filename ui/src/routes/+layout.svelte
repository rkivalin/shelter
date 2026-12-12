<script lang="ts">
	import '../app.css';
	import { goto } from '$app/navigation';
	import { page } from '$app/state';
	import { api, signInPath } from '#lib/api.js';
	import { sentence } from '#lib/format.js';
	import type { LayoutProps } from './$types';

	let { data, children }: LayoutProps = $props();

	let failed = $state<string | null>(null);

	async function signOut() {
		failed = null;
		try {
			await api(fetch, '/auth/session', { method: 'DELETE' });
		} catch (err) {
			failed = err instanceof Error ? err.message : String(err);
			return;
		}
		await goto('/', { refreshAll: true });
	}
</script>

<header>
	<div class="bar">
		<a class="brand" href="/">shelter</a>
		<nav aria-label="Account">
			{#if data.viewer}
				<span class="viewer">
					{data.viewer.name}
					{#if data.viewer.admin}<span class="chip">admin</span>{/if}
				</span>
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

<main>
	{@render children()}
</main>

<style>
	header {
		border-bottom: 1px solid var(--border);
		background: var(--surface);
	}

	.bar,
	main {
		width: 100%;
		max-width: 76rem;
		margin: 0 auto;
		padding: 0 1.25rem;
	}

	.bar {
		display: flex;
		align-items: center;
		justify-content: space-between;
		gap: 1rem;
		min-height: 3.25rem;
	}

	.brand {
		font-weight: 700;
		font-size: 1.1rem;
		letter-spacing: 0.01em;
		color: var(--text);
	}

	nav {
		display: flex;
		align-items: center;
		gap: 1rem;
	}

	.viewer {
		display: inline-flex;
		align-items: center;
		gap: 0.4rem;
		color: var(--muted);
	}

	main {
		flex: 1;
		padding-top: 1.75rem;
		padding-bottom: 3rem;
	}
</style>
