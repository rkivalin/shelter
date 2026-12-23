<script lang="ts">
	import { refreshAll } from '$app/navigation';
	import { api } from '#lib/api.js';
	import { ask } from '#lib/ask.js';
	import { named } from '#lib/phrase.js';
	import { afterDeleting } from '#lib/principals.js';
	import type { Principal } from '#lib/types.js';
	import type { PageProps } from './$types';

	let { data }: PageProps = $props();

	const COMES_BACK =
		'A user who signs in again comes back as a new principal, without grants: disable a user to keep them out.';

	let principal = $derived(data.principal);
	let kind = $derived(principal.kind);

	async function update(id: number, change: { admin?: boolean; disabled?: boolean }) {
		await api<Principal>(fetch, `/api/v1/principals/${id}`, {
			method: 'PATCH',
			body: JSON.stringify(change)
		});
		await refreshAll();
	}

	function askDisabled(button: HTMLButtonElement) {
		const { id, disabled } = principal;
		const who = named(principal.name);
		ask(button, {
			title: [disabled ? 'Enable ' : 'Disable ', who, '?'],
			text: [
				disabled
					? 'It can log in again, with the tokens and the grants it has. The sessions it had stay ended.'
					: 'It is signed out of this UI and loses the API at once. It loses the registry within 5 minutes, when its clients next ask for a registry token. It keeps its tokens and its grants, and you can enable it again.'
			],
			action: `${disabled ? 'Enable' : 'Disable'} ${kind}`,
			async run() {
				await update(id, { disabled: !disabled });
				return { said: [disabled ? 'Enabled ' : 'Disabled ', who] };
			}
		});
	}

	function askAdmin(button: HTMLButtonElement) {
		const { id, admin } = principal;
		const who = named(principal.name);
		ask(button, {
			title: admin
				? ['Take the global admin flag from ', who, '?']
				: ['Make ', who, ' a global admin?'],
			text: [
				admin
					? 'It keeps what its grants allow. You can make it a global admin again.'
					: 'It may then do everything in every namespace, and manage every principal, you included. You can take the flag away again.'
			],
			action: admin ? 'Remove global admin' : 'Make global admin',
			async run() {
				await update(id, { admin: !admin });
				return {
					said: admin ? [who, ' is no longer a global admin'] : ['Made ', who, ' a global admin']
				};
			}
		});
	}

	function askDelete(button: HTMLButtonElement) {
		const { id } = principal;
		const who = named(principal.name);
		const said = [`Deleted the ${kind} `, who];
		ask(button, {
			title: [`Delete the ${kind} `, who, '?'],
			text: [afterDeleting(data.tokens, data.grants), ...(kind === 'user' ? [COMES_BACK] : [])],
			action: `Delete ${kind}`,
			danger: true,
			async run() {
				await api(fetch, `/api/v1/principals/${id}`, { method: 'DELETE' });
				return { said, path: '/principals' };
			}
		});
	}
</script>

{#if principal.managed && !principal.disabled}
	<section class="block">
		<h2>Nothing to change here</h2>
		<p>
			The principals file says what this robot is. It can be deleted here once it has left the file.
		</p>
	</section>
{:else}
	{#if !principal.managed}
		<section class="block">
			<h2>{principal.disabled ? 'Enable' : 'Disable'}</h2>
			<p>
				{#if principal.disabled}
					Lets the {kind} log in again, with the tokens and the grants it has. The sessions it had stay
					ended.
				{:else}
					Keeps the {kind} from logging in. It keeps its tokens and its grants, and can be enabled again.
				{/if}
			</p>
			<button type="button" class="button" onclick={(event) => askDisabled(event.currentTarget)}>
				{principal.disabled ? 'Enable' : 'Disable'}
				{kind}
			</button>
		</section>
		<section class="block">
			<h2>Global admin</h2>
			<p>
				{#if principal.admin}
					It is a global admin: it may do everything in every namespace, and manage every principal.
					Without the flag it keeps what its grants allow.
					{#if kind === 'user'}
						A user named by <code>bootstrap_admin</code> in the configuration becomes one again at their
						next sign-in.
					{/if}
				{:else}
					A global admin may do everything in every namespace, and manage every principal.
				{/if}
			</p>
			<button type="button" class="button" onclick={(event) => askAdmin(event.currentTarget)}>
				{principal.admin ? 'Remove global admin' : 'Make global admin'}
			</button>
		</section>
	{/if}
	<section class="block">
		<h2>Delete the {kind}</h2>
		<p>
			Deletes it with its tokens and its grants, for good. {kind === 'user' ? COMES_BACK : ''}
		</p>
		<button type="button" class="button danger" onclick={(event) => askDelete(event.currentTarget)}>
			Delete {kind}
		</button>
	</section>
{/if}
