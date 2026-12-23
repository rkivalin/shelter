<script lang="ts">
	import { onMount, tick } from 'svelte';
	import { goto, invalidate } from '$app/navigation';
	import { VIEWER, api } from '#lib/api.js';
	import Field from '#lib/components/Field.svelte';
	import Problem from '#lib/components/Problem.svelte';
	import type { Phrase } from '#lib/phrase.js';
	import { refusedCredentials, type Credentials } from '#lib/sign-in.js';
	import { titleOf } from '#lib/title.js';
	import type { PageProps } from './$types';

	const id = $props.id();

	let { data }: PageProps = $props();

	let token = $state('');
	let name = $state('');
	let password = $state('');
	let pending = $state(false);
	/** What the last sign-in with credentials failed with, and what that says of them. */
	let failed = $state.raw<{ form: Credentials; err: unknown; wrong: Phrase | null } | null>(null);
	let tried = $state(false);

	// What went wrong in the sign-in through single sign-on that brought the
	// browser here shows until the user signs in with credentials.
	let problem = $derived(tried ? null : data.failure);

	const secrets: Partial<Record<Credentials, HTMLInputElement>> = {};

	function wrong(form: Credentials): Phrase | null {
		return failed?.form === form ? failed.wrong : null;
	}

	function edited(form: Credentials) {
		if (wrong(form) !== null) {
			failed = null;
		}
	}

	// A page sends the browser here when its session is over, and then the
	// viewer that the layout read before is gone.
	onMount(() => {
		if (data.viewer !== null) {
			invalidate(VIEWER);
		}
	});

	let oidc = $derived(`/auth/oidc?${new URLSearchParams({ return_to: data.returnTo })}`);

	async function signIn(event: SubmitEvent, form: Credentials, body: Record<string, string>) {
		event.preventDefault();
		if (pending) {
			return;
		}
		pending = true;
		tried = true;
		failed = null;
		try {
			await api(fetch, '/auth/session', { method: 'POST', body: JSON.stringify(body) });
			await goto(data.returnTo, { refreshAll: true, replace: true });
		} catch (err) {
			failed = { form, err, wrong: refusedCredentials(form, err) };
			if (failed.wrong !== null) {
				await tick();
				secrets[form]?.focus();
				secrets[form]?.select();
			}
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
		<p class="error" role="alert">{problem}</p>
	{/if}

	{#if data.methods.oidc}
		<a class="button primary wide-button" href={oidc} data-sveltekit-reload>
			Sign in with single sign-on
		</a>
		<p class="or muted">or with an access token or the credentials of a robot</p>
	{/if}

	{#snippet action(form: Credentials, label: string)}
		{#if failed?.form === form && failed.wrong === null}<Problem error={failed.err} />{/if}
		<button class="button" type="submit" aria-disabled={pending}>{label}</button>
	{/snippet}

	<form onsubmit={(event) => signIn(event, 'token', { token })}>
		<Field label="Access token" wrong={wrong('token')}>
			{#snippet control(attributes)}
				<input
					{...attributes}
					type="password"
					bind:this={secrets.token}
					bind:value={token}
					oninput={() => edited('token')}
					autocomplete="off"
					spellcheck="false"
					required
				/>
			{/snippet}
		</Field>
		{@render action('token', 'Sign in with the token')}
	</form>

	<form onsubmit={(event) => signIn(event, 'password', { name, password })}>
		<Field label="Name">
			{#snippet control(attributes)}
				<input
					{...attributes}
					aria-invalid={wrong('password') === null ? undefined : 'true'}
					aria-describedby={wrong('password') === null ? undefined : `${id}-wrong`}
					bind:value={name}
					oninput={() => edited('password')}
					autocomplete="username"
					autocapitalize="none"
					spellcheck="false"
					required
				/>
			{/snippet}
		</Field>
		<Field {id} label="Password" wrong={wrong('password')}>
			{#snippet control(attributes)}
				<input
					{...attributes}
					type="password"
					bind:this={secrets.password}
					bind:value={password}
					oninput={() => edited('password')}
					autocomplete="current-password"
					required
				/>
			{/snippet}
		</Field>
		{@render action('password', 'Sign in with the password')}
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
	}

	form + form {
		border-top: 1px solid var(--border);
		margin-top: 1.5rem;
		padding-top: 1.25rem;
	}

	form :global(p.error),
	form :global(p.notice) {
		margin-bottom: 1rem;
	}
</style>
