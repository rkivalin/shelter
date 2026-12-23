<script lang="ts">
	import { onMount } from 'svelte';
	import { goto, invalidate } from '$app/navigation';
	import { VIEWER, api } from '#lib/api.js';
	import { sentence } from '#lib/format.js';
	import { titleOf } from '#lib/title.js';
	import type { PageProps } from './$types';

	let { data }: PageProps = $props();

	let token = $state('');
	let name = $state('');
	let password = $state('');
	let pending = $state(false);
	let failed = $state<string | null>(null);
	let tried = $state(false);

	// What went wrong in the sign-in through single sign-on that brought the
	// browser here shows until the user signs in with credentials.
	let problem = $derived(tried ? failed : data.failure);

	// A page sends the browser here when its session is over, and then the
	// viewer that the layout read before is gone.
	onMount(() => {
		if (data.viewer !== null) {
			invalidate(VIEWER);
		}
	});

	let oidc = $derived(`/auth/oidc?${new URLSearchParams({ return_to: data.returnTo })}`);

	async function signIn(event: SubmitEvent, body: Record<string, string>) {
		event.preventDefault();
		pending = true;
		tried = true;
		failed = null;
		try {
			await api(fetch, '/auth/session', { method: 'POST', body: JSON.stringify(body) });
			await goto(data.returnTo, { refreshAll: true, replace: true });
		} catch (err) {
			failed = err instanceof Error ? err.message : String(err);
		} finally {
			pending = false;
		}
	}
</script>

<svelte:head>
	<title>{titleOf('Sign in')}</title>
</svelte:head>

<div class="sign-in">
	<h1>Sign in</h1>
	{#if data.viewer}
		<p class="muted">
			You are signed in as {data.viewer.name}. Signing in again ends that session.
		</p>
	{/if}

	{#if problem}
		<p class="error" role="alert">{sentence(problem)}</p>
	{/if}

	{#if data.methods.oidc}
		<a class="button primary wide-button" href={oidc} data-sveltekit-reload>
			Sign in with single sign-on
		</a>
		<p class="or muted">or with an access token or the credentials of a robot</p>
	{/if}

	<form onsubmit={(event) => signIn(event, { token })}>
		<label for="token">Access token</label>
		<input
			id="token"
			type="password"
			bind:value={token}
			autocomplete="off"
			spellcheck="false"
			required
		/>
		<button class="button" type="submit" disabled={pending}>Sign in with the token</button>
	</form>

	<form onsubmit={(event) => signIn(event, { name, password })}>
		<label for="name">Name</label>
		<input id="name" bind:value={name} autocomplete="username" spellcheck="false" required />
		<label for="password">Password</label>
		<input
			id="password"
			type="password"
			bind:value={password}
			autocomplete="current-password"
			required
		/>
		<button class="button" type="submit" disabled={pending}>Sign in</button>
	</form>
</div>

<style>
	.sign-in {
		max-width: 24rem;
		margin: 1rem auto;
	}

	h1 {
		margin-bottom: 1rem;
	}

	.wide-button {
		width: 100%;
		margin-top: 0.5rem;
	}

	.or {
		text-align: center;
		font-size: 0.9rem;
		margin: 1rem 0 0;
	}

	form {
		margin-top: 1rem;
		padding-top: 0.25rem;
	}

	form + form {
		border-top: 1px solid var(--border);
		margin-top: 1.5rem;
		padding-top: 0.75rem;
	}

	form .button {
		margin-top: 0.9rem;
	}
</style>
