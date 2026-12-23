<script lang="ts">
	import { refreshAll } from '$app/navigation';
	import { api } from '#lib/api.js';
	import { ask } from '#lib/ask.js';
	import NewToken from '#lib/components/NewToken.svelte';
	import { dialogs } from '#lib/dialogs.svelte.js';
	import { formatAge, formatDay, formatTime, formatUse } from '#lib/format.js';
	import { named } from '#lib/phrase.js';
	import { hasExpired } from '#lib/tokens.js';
	import type { Token } from '#lib/types.js';
	import type { PageProps } from './$types';

	let { data }: PageProps = $props();

	let principal = $derived(data.principal);
	let self = $derived(data.viewer?.id === principal.id);

	let exact = $state(false);

	function askDelete(button: HTMLButtonElement, { id, name }: Token) {
		const path = `/api/v1/principals/${principal.id}/tokens/${id}`;
		ask(button, {
			title: ['Delete the token ', named(name), '?'],
			text: [
				"It logs nobody in from then on, and the sessions it opened end. This can't be undone.",
				'A client that logged in with it keeps its registry token for up to 5 minutes.'
			],
			action: 'Delete token',
			danger: true,
			async run() {
				await api(fetch, path, { method: 'DELETE' });
				// The session of the viewer may have been opened with it.
				await refreshAll();
				return { said: ['Deleted the token ', named(name)] };
			}
		});
	}
</script>

{#snippet time(at: string, short: (at: string) => string)}
	<time datetime={at} title={formatTime(at)}>{exact ? formatTime(at) : short(at)}</time>
{/snippet}

<section>
	<div class="head">
		<h2>{self ? 'Your tokens' : 'Tokens'}</h2>
		{#if self || principal.kind === 'robot'}
			<div class="tools">
				<button
					type="button"
					class="button primary"
					onclick={(event) =>
						dialogs.open(NewToken, { owner: principal, own: self }, event.currentTarget)}
				>
					New token
				</button>
			</div>
		{/if}
	</div>
	<p class="hint">
		{#if self}
			A client such as docker or helm logs in to the registry with your name and an access token as
			the password. A token also signs in to this UI and calls the API, as
			<code>Authorization: Bearer</code>.
		{:else if principal.kind === 'user'}
			A user creates their own tokens. You may delete them.
		{:else}
			A client logs in to the registry with the name of the robot and an access token as the
			password.
		{/if}
	</p>

	{#if data.tokens.length === 0}
		<p class="empty">
			{self ? 'You have no access token.' : `${principal.name} has no access token.`}
		</p>
	{:else}
		<table class="table blocks">
			<thead>
				<tr>
					<th class="name">Name</th>
					<th>Created</th>
					<th>Expires</th>
					<th>Last used</th>
					<th class="change"><span class="offscreen">Delete</span></th>
				</tr>
			</thead>
			<tbody>
				{#each data.tokens as token (token.id)}
					<tr>
						<td class="key">{token.name}</td>
						<td class="muted" data-label="Created">
							{@render time(token.created_at, formatAge)}
						</td>
						<td data-label="Expires">
							{#if token.expires_at === null}
								<span class="muted">never</span>
							{:else if hasExpired(token.expires_at)}
								<span>
									<span class="chip">expired</span>
									{@render time(token.expires_at, formatDay)}
								</span>
							{:else}
								{@render time(token.expires_at, formatDay)}
							{/if}
						</td>
						<td class="muted" data-label="Last used">
							{#if token.last_used_at === null}
								never
							{:else}
								{@render time(token.last_used_at, formatUse)}
							{/if}
						</td>
						<td class="change">
							<div class="buttons">
								<button
									type="button"
									class="button danger"
									aria-label={`Delete the token ${token.name}`}
									onclick={(event) => askDelete(event.currentTarget, token)}
								>
									Delete
								</button>
							</div>
						</td>
					</tr>
				{/each}
			</tbody>
		</table>
		<p class="hint">
			<button type="button" class="link" aria-pressed={exact} onclick={() => (exact = !exact)}>
				Exact times
			</button>
		</p>
	{/if}
</section>

<style>
	.head {
		margin: 1.4rem 0 0.75rem;
	}

	h2 {
		margin: 0;
	}

	.hint {
		max-width: 48rem;
	}

	.table {
		table-layout: fixed;
	}

	.name {
		width: 30%;
	}

	.key {
		font-weight: 500;
		overflow-wrap: anywhere;
	}

	th.change {
		width: 5.5rem;
	}

	.link[aria-pressed='true'] {
		font-weight: 600;
		color: var(--text);
	}
</style>
