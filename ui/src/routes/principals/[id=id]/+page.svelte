<script lang="ts">
	import { ALLOWS, given } from '#lib/permissions.js';
	import { namespaceNamed } from '#lib/phrase.js';
	import type { PageProps } from './$types';

	let { data }: PageProps = $props();

	let principal = $derived(data.principal);
	let self = $derived(data.viewer?.id === principal.id);
	let partial = $derived(!self && data.viewer?.admin !== true);
</script>

<section>
	<h2>Grants</h2>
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
				</tr>
			</thead>
			<tbody>
				{#each data.grants as { namespace, permissions } (namespace.id)}
					<tr>
						<td class="key">
							<a class="mono" href={`/namespaces/${namespace.id}`}>
								{namespaceNamed(namespace.prefix).name}
							</a>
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
					</tr>
				{/each}
			</tbody>
		</table>
		<p class="hint">
			A grant is changed on the page of its namespace, by an admin of the namespace.
		</p>
	{/if}
	{#if principal.admin}
		<p class="hint">
			As a global admin {self ? 'you may' : 'it may'} do everything in every namespace all the same.
		</p>
	{/if}
</section>

<style>
	h2 {
		margin-top: 1.4rem;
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

	.key {
		font-weight: 500;
		overflow-wrap: anywhere;
	}
</style>
