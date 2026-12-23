<script lang="ts">
	import { refreshAll } from '$app/navigation';
	import GrantDialog from '#lib/components/GrantDialog.svelte';
	import { dialogs } from '#lib/dialogs.svelte.js';
	import { withoutGrantIn } from '#lib/grants.js';
	import { ALLOWS, PERMISSIONS, given } from '#lib/permissions.js';
	import { namespaceNamed } from '#lib/phrase.js';
	import { askToRemove } from '#lib/remove-grant.js';
	import type { HeldGrant, Principal } from '#lib/types.js';
	import type { PageProps } from './$types';

	let { data }: PageProps = $props();

	let principal = $derived(data.principal);
	let self = $derived(data.viewer?.id === principal.id);
	let partial = $derived(!self && data.viewer?.admin !== true);

	let administered = $derived(new Set(data.administered.map(({ id }) => id)));
	let free = $derived(withoutGrantIn(data.administered, data.grants));

	// The viewer may have changed what it may do itself, which the header shows too.
	async function onchanged(): Promise<undefined> {
		await refreshAll();
	}

	function add(button: HTMLButtonElement, viewer: Principal) {
		dialogs.open(GrantDialog, { namespace: free, principal, viewer, onstored: onchanged }, button);
	}

	function edit(button: HTMLButtonElement, viewer: Principal, grant: HeldGrant) {
		dialogs.open(GrantDialog, { ...grant, principal, viewer, onstored: onchanged }, button);
	}

	function remove(button: HTMLButtonElement, viewer: Principal, grant: HeldGrant) {
		askToRemove(button, {
			grant: { ...grant, principal },
			admin: principal.admin,
			viewer,
			onremoved: onchanged
		});
	}
</script>

{#if data.viewer}
	{@const viewer = data.viewer}
	<section>
		<div class="head">
			<h2>Grants</h2>
			{#if free.length > 0}
				<div class="tools">
					<button
						type="button"
						class="button primary"
						onclick={(event) => add(event.currentTarget, viewer)}
					>
						Add grant
					</button>
				</div>
			{/if}
		</div>
		{#if partial}
			<p class="hint">You see its grants in the namespaces that you administer only.</p>
		{/if}
		{#if principal.disabled}
			<p class="hint">It is disabled: its grants allow it nothing until it is enabled again.</p>
		{/if}
		{#if data.grants.length === 0}
			<p class="empty">
				{#if self}
					You have no grant in any namespace.
				{:else if partial}
					It has no grant in a namespace that you administer.
				{:else}
					It has no grant in any namespace.
				{/if}
			</p>
		{:else}
			<table class="table blocks">
				<thead>
					<tr>
						<th class="where">Namespace</th>
						<th class="visibility">Visibility</th>
						<th>Permissions</th>
						{#if administered.size > 0}
							<th class="change"><span class="offscreen">Change</span></th>
						{/if}
					</tr>
				</thead>
				<tbody>
					{#each data.grants as grant (grant.namespace.id)}
						{@const { namespace, permissions } = grant}
						{@const name = namespaceNamed(namespace.prefix).name}
						{@const changes = administered.has(namespace.id)}
						<tr>
							<td class="key">
								<a class="mono" href={`/namespaces/${namespace.id}`}>{name}</a>
							</td>
							<td data-label="Visibility">
								<span class="chip" class:strong={namespace.visibility === 'public'}>
									{namespace.visibility}
								</span>
							</td>
							<td data-label="Permissions">
								<div class="chips">
									{#each given(permissions) as permission (permission)}
										<span class="chip" title={ALLOWS[permission]}>{permission}</span>
									{/each}
								</div>
							</td>
							{#if administered.size > 0}
								<td class="change" class:none={!changes}>
									{#if changes}
										<div class="buttons">
											<button
												type="button"
												class="button"
												aria-label={`Edit the grant in ${name}`}
												onclick={(event) => edit(event.currentTarget, viewer, grant)}
											>
												Edit
											</button>
											<button
												type="button"
												class="button"
												aria-label={`Remove the grant in ${name}`}
												onclick={(event) => remove(event.currentTarget, viewer, grant)}
											>
												Remove
											</button>
										</div>
									{/if}
								</td>
							{/if}
						</tr>
					{/each}
				</tbody>
			</table>
			{#if data.grants.some(({ namespace }) => !administered.has(namespace.id))}
				<details>
					<summary>What each permission allows</summary>
					<dl class="facts">
						{#each PERMISSIONS as permission (permission)}
							<dt>{permission}</dt>
							<dd>{ALLOWS[permission]}</dd>
						{/each}
					</dl>
				</details>
			{/if}
		{/if}
		{#if principal.admin}
			<p class="hint">
				As a global admin {self ? 'you may' : 'it may'} do everything in every namespace all the same.
			</p>
		{/if}
	</section>
{/if}

<style>
	.head {
		margin: 1.4rem 0 0.75rem;
	}

	h2 {
		margin: 0;
	}

	.table {
		table-layout: fixed;
	}

	.where {
		width: 40%;
	}

	.visibility {
		width: 16%;
	}

	th.change {
		width: 9.5rem;
	}

	.key {
		font-weight: 500;
		overflow-wrap: anywhere;
	}
</style>
