<script lang="ts">
	import { untrack } from 'svelte';
	import { api } from '#lib/api.js';
	import { ask } from '#lib/ask.js';
	import GrantDialog from '#lib/components/GrantDialog.svelte';
	import Words from '#lib/components/Words.svelte';
	import { dialogs, type Next } from '#lib/dialogs.svelte.js';
	import { endsAdmin, withGrant, withoutGrant, type StoredGrant } from '#lib/grants.js';
	import { ALLOWS, given, lost } from '#lib/permissions.js';
	import { named, namespaceNamed, type Phrase } from '#lib/phrase.js';
	import { principalPath } from '#lib/sections.js';
	import type { Grant, Namespace, Principal } from '#lib/types.js';

	let {
		namespace,
		grants,
		principals,
		viewer
	}: {
		namespace: Namespace;
		grants: Grant[];
		principals: Principal[];
		viewer: Principal;
	} = $props();

	let base = $derived(`/api/v1/namespaces/${namespace.id}/grants`);

	// The editor owns the grants from here on, and its page makes a new one
	// for another namespace.
	let saved = $state.raw(untrack(() => grants));

	let disabled = $derived(new Set(principals.filter((each) => each.disabled).map(({ id }) => id)));

	// Who is no admin of the namespace any more may not see its grants.
	function onstored(grant: StoredGrant): Next | undefined {
		if (endsAdmin(viewer, grant)) {
			return { path: `/namespaces/${namespace.id}`, replace: true };
		}
		saved = withGrant(saved, grant);
	}

	function add(button: HTMLButtonElement) {
		dialogs.open(
			GrantDialog,
			{ namespace, principal: withoutGrant(principals, saved), viewer, onstored },
			button
		);
	}

	function edit(button: HTMLButtonElement, { principal, permissions }: Grant) {
		dialogs.open(GrantDialog, { namespace, principal, permissions, viewer, onstored }, button);
	}

	function afterRemoving(grant: Grant): Phrase {
		const { id, name } = grant.principal;
		const admin = principals.some((principal) => principal.id === id && principal.admin);
		const verbs = lost(grant.permissions, namespace.visibility);
		if (id === viewer.id && viewer.admin) {
			return ['As a global admin you may do everything here without it.'];
		}
		if (admin) {
			return ['As a global admin, ', named(name), ' may do everything here without it.'];
		}
		if (verbs === null) {
			return [named(name), ' may still pull here, as anyone may. You can give the grant back.'];
		}
		if (id === viewer.id) {
			return [
				`You may no longer ${verbs} here, and an admin of the namespace has to give the grant back.`
			];
		}
		return [
			named(name),
			` may no longer ${verbs} here. A client that is logged in learns of it within 5 minutes. You can give the grant back.`
		];
	}

	function askRemove(button: HTMLButtonElement, grant: Grant) {
		const { id, name } = grant.principal;
		const where = namespaceNamed(namespace.prefix);
		ask(button, {
			title:
				id === viewer.id
					? ['Remove your own grant in ', where, '?']
					: ['Remove the grant of ', named(name), ' in ', where, '?'],
			text: [afterRemoving(grant)],
			action: 'Remove grant',
			async run() {
				await api(fetch, `${base}/${id}`, { method: 'DELETE' });
				const said: Phrase = ['Removed the grant of ', named(name), ' in ', where];
				if (id === viewer.id && !viewer.admin) {
					return { said, path: '/namespaces', replace: true };
				}
				saved = saved.filter((each) => each.principal.id !== id);
				return { said };
			}
		});
	}
</script>

<div class="head">
	<h2>Grants</h2>
	<div class="tools">
		<button type="button" class="button primary" onclick={(event) => add(event.currentTarget)}>
			Add grant
		</button>
	</div>
</div>

{#if saved.length === 0}
	<p class="muted">
		No principal has a grant here. Global admins may do everything in the namespace all the same.
	</p>
{:else}
	<table class="table blocks">
		<thead>
			<tr>
				<th class="who">Principal</th>
				<th>Permissions</th>
				<th class="change"><span class="offscreen">Change</span></th>
			</tr>
		</thead>
		<tbody>
			{#each saved as grant (grant.principal.id)}
				{@const { id, name, kind } = grant.principal}
				<tr>
					<td class="who key">
						<a href={principalPath(id)}><Words phrase={[named(name)]} /></a>
						<span class="chip">{kind}</span>
						{#if disabled.has(id)}<span class="chip">disabled</span>{/if}
						{#if id === viewer.id}<span class="chip">you</span>{/if}
					</td>
					<td data-label="Permissions">
						<div class="chips">
							{#each given(grant.permissions) as permission (permission)}
								<span class="chip" title={ALLOWS[permission]}>{permission}</span>
							{/each}
						</div>
					</td>
					<td class="change">
						<div class="buttons">
							<button
								type="button"
								class="button"
								aria-label={`Edit the grant of ${name}`}
								onclick={(event) => edit(event.currentTarget, grant)}
							>
								Edit
							</button>
							<button
								type="button"
								class="button"
								aria-label={`Remove the grant of ${name}`}
								onclick={(event) => askRemove(event.currentTarget, grant)}
							>
								Remove
							</button>
						</div>
					</td>
				</tr>
			{/each}
		</tbody>
	</table>
{/if}

<p class="hint">
	A client learns of a change when it next asks for a registry token, within 5 minutes. Global
	admins may do everything in every namespace without a grant.
</p>

<style>
	.head {
		margin: 1.4rem 0 0.75rem;
	}

	h2 {
		margin: 0;
	}

	/* A long name breaks, and pushes nothing out of view. */
	.table {
		table-layout: fixed;
	}

	th.who {
		width: 45%;
	}

	.who a {
		margin-right: 0.3rem;
		font-weight: 500;
	}

	th.change {
		width: 9.5rem;
	}

	.change {
		padding-right: 0;
	}

	.buttons {
		display: flex;
		justify-content: flex-end;
		gap: 0.4rem;
	}

	.buttons .button {
		padding: 0.2rem 0.7rem;
		font-size: 0.93rem;
	}

	.hint {
		max-width: 46rem;
	}

	@media (max-width: 640px) {
		td.change {
			padding-top: 0.5rem;
		}

		.buttons {
			justify-content: flex-start;
			gap: 0.5rem;
		}
	}
</style>
