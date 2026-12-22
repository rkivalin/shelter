<script lang="ts">
	import { untrack } from 'svelte';
	import { refreshAll } from '$app/navigation';
	import { api } from '#lib/api.js';
	import { ask } from '#lib/ask.js';
	import Command from '#lib/components/Command.svelte';
	import Problem from '#lib/components/Problem.svelte';
	import Time from '#lib/components/Time.svelte';
	import { focusPlace, placeOf } from '#lib/focus.js';
	import { formatDay, formatTime, formatUse } from '#lib/format.js';
	import { named } from '#lib/phrase.js';
	import { status } from '#lib/status.svelte.js';
	import { DEFAULT_LIFETIME, LIFETIMES, expiresAt, hasExpired, loginCommand } from '#lib/tokens.js';
	import type { CreatedToken, Principal, Token } from '#lib/types.js';

	let {
		owner,
		tokens,
		own,
		creates,
		registry
	}: {
		/** Whose tokens they are. */
		owner: Principal;
		tokens: Token[];
		/** Whether they are the viewer's own. */
		own: boolean;
		/** Whether the viewer may create tokens for the owner. */
		creates: boolean;
		/** The host that clients log in to. */
		registry: string;
	} = $props();

	let base = $derived(`/api/v1/principals/${own ? 'self' : owner.id}/tokens`);

	// The list owns the tokens from here on, and its page makes a new one
	// for another principal.
	let list = $state(untrack(() => tokens));
	let created = $state<CreatedToken | null>(null);

	let name = $state('');
	let lifetime = $state(DEFAULT_LIFETIME);
	let pending = $state(false);
	let failed = $state<unknown>(null);

	async function create(event: SubmitEvent) {
		event.preventDefault();
		const place = placeOf(event.submitter as HTMLButtonElement);
		pending = true;
		failed = null;
		status.clear();
		try {
			const token = await api<CreatedToken>(fetch, base, {
				method: 'POST',
				body: JSON.stringify({ name, expires_at: expiresAt(LIFETIMES[lifetime].days) })
			});
			const { token: _, ...listed } = token;
			list = [...list, listed].sort((a, b) => (a.name < b.name ? -1 : 1));
			created = token;
			name = '';
			status.say(['Created the token ', named(token.name)]);
		} catch (err) {
			failed = err;
		} finally {
			pending = false;
			await focusPlace(place);
		}
	}

	function askDelete(button: HTMLButtonElement, token: Token) {
		ask(button, {
			title: ['Delete the token ', named(token.name), '?'],
			text: [
				["It logs nobody in from then on, and the sessions it opened end. This can't be undone."],
				'A client that logged in with it keeps its registry token for up to 5 minutes.'
			],
			action: 'Delete token',
			danger: true,
			async run() {
				await api(fetch, `${base}/${token.id}`, { method: 'DELETE' });
				// The session of the viewer may have been opened with it.
				if (own) {
					await refreshAll();
				}
				list = list.filter((each) => each.id !== token.id);
				if (created?.id === token.id) {
					created = null;
				}
				return { said: ['Deleted the token ', named(token.name)] };
			}
		});
	}
</script>

{#if created}
	<div class="created notice" role="status">
		<p>
			<strong>The token “{created.name}”</strong> is shown only this once: copy it now.
		</p>
		<Command command={created.token} />
		<p>Log in to the registry with it as the password:</p>
		<Command command={loginCommand(registry, owner.name)} />
		<div class="actions">
			<button type="button" class="button" onclick={() => (created = null)}>Done</button>
		</div>
	</div>
{/if}

{#if list.length === 0}
	<p class="muted">{own ? 'You have no access token.' : `${owner.name} has no access token.`}</p>
{:else}
	<div class="scroll">
		<table class="table">
			<thead>
				<tr>
					<th>Name</th>
					<th class="wide">Created</th>
					<th>Expires</th>
					<th>Last used</th>
					<th><span class="offscreen">Delete</span></th>
				</tr>
			</thead>
			<tbody>
				{#each list as token (token.id)}
					<tr>
						<td class="name">{token.name}</td>
						<td class="wide muted"><Time at={token.created_at} /></td>
						<td>
							{#if token.expires_at === null}
								<span class="muted">never</span>
							{:else if hasExpired(token.expires_at)}
								<span class="chip" title={formatTime(token.expires_at)}>expired</span>
							{:else}
								<time datetime={token.expires_at} title={formatTime(token.expires_at)}>
									{formatDay(token.expires_at)}
								</time>
							{/if}
						</td>
						<td class="muted">
							{#if token.last_used_at === null}
								never
							{:else}
								<time datetime={token.last_used_at} title={formatTime(token.last_used_at)}>
									{formatUse(token.last_used_at)}
								</time>
							{/if}
						</td>
						<td class="delete">
							<button
								type="button"
								class="button danger"
								aria-label={`Delete the token ${token.name}`}
								onclick={(event) => askDelete(event.currentTarget, token)}
							>
								Delete
							</button>
						</td>
					</tr>
				{/each}
			</tbody>
		</table>
	</div>
	<p class="hint">
		A client that logged in with a deleted token keeps its registry token, for up to 5 minutes.
	</p>
{/if}

{#if creates}
	<form onsubmit={create}>
		<h3>Create a token</h3>
		<div class="row">
			<div class="field">
				<label for="token-name">Name</label>
				<input
					id="token-name"
					bind:value={name}
					placeholder={own ? 'laptop' : 'deploy'}
					autocomplete="off"
					spellcheck="false"
					required
				/>
			</div>
			<div class="field">
				<label for="token-lifetime">Expires after</label>
				<select id="token-lifetime" bind:value={lifetime}>
					{#each LIFETIMES as choice, index (choice.label)}
						<option value={index}>{choice.label}</option>
					{/each}
				</select>
			</div>
			<button class="button primary" type="submit" disabled={pending}>Create token</button>
		</div>
		{#if failed}<Problem error={failed} />{/if}
	</form>
{/if}

<style>
	.created {
		margin-bottom: 1.25rem;
	}

	.created p {
		margin: 0.5rem 0;
	}

	.created :global(.command) {
		background: var(--background);
	}

	.name {
		font-weight: 500;
		overflow-wrap: anywhere;
	}

	.delete {
		text-align: right;
	}

	form h3 {
		margin-top: 1.5rem;
	}

	.row {
		display: flex;
		flex-wrap: wrap;
		align-items: flex-end;
		gap: 0.75rem;
	}

	.field {
		flex: 1 1 12rem;
		max-width: 22rem;
	}

	.field label {
		margin-top: 0;
	}
</style>
