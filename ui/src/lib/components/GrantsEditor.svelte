<script lang="ts">
	import { untrack } from 'svelte';
	import GrantDialog from '#lib/components/GrantDialog.svelte';
	import Words from '#lib/components/Words.svelte';
	import { dialogs, type Next } from '#lib/dialogs.svelte.js';
	import { endsAdmin, withGrant, withoutGrant, type StoredGrant } from '#lib/grants.js';
	import { ALLOWS, given } from '#lib/permissions.js';
	import { named } from '#lib/phrase.js';
	import { askToRemove } from '#lib/remove-grant.js';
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

	// The editor owns the grants from here on, and its page makes a new one
	// for another namespace.
	let saved = $state.raw(untrack(() => grants));

	let disabled = $derived(new Set(principals.filter((each) => each.disabled).map(({ id }) => id)));

	// Who is no admin of the namespace any more may not see its grants.
	function onstored(grant: StoredGrant): Next | undefined {
		if (endsAdmin(viewer, grant)) {
			return { path: `/namespaces/${grant.namespace.id}`, replace: true };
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

	function askRemove(button: HTMLButtonElement, grant: Grant) {
		const { id } = grant.principal;
		askToRemove(button, {
			grant: { ...grant, namespace },
			admin: principals.some((principal) => principal.id === id && principal.admin),
			viewer,
			onremoved() {
				if (id === viewer.id && !viewer.admin) {
					return { path: '/namespaces', replace: true };
				}
				saved = saved.filter((each) => each.principal.id !== id);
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

	.hint {
		max-width: 46rem;
	}
</style>
