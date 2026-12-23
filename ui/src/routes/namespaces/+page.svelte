<script lang="ts">
	import NewNamespace from '#lib/components/NewNamespace.svelte';
	import Time from '#lib/components/Time.svelte';
	import { dialogs } from '#lib/dialogs.svelte.js';
	import { NAMESPACES } from '#lib/sections.js';
	import { titleOf } from '#lib/title.js';
	import type { PageProps } from './$types';

	let { data }: PageProps = $props();

	let namespaces = $derived(data.list.namespaces);
	let admin = $derived(data.viewer?.admin === true);
</script>

<svelte:head>
	<title>{titleOf(NAMESPACES.name)}</title>
</svelte:head>

<div class="head">
	<h1>Namespaces</h1>
	{#if admin}
		<button
			type="button"
			class="button primary"
			onclick={(event) => dialogs.open(NewNamespace, {}, event.currentTarget)}
		>
			New namespace
		</button>
	{/if}
</div>
<p class="muted intro">
	A namespace is a prefix of repository names, and a repository belongs to the longest one that its
	name begins with. Who may do what in a repository, whether anyone may pull from it and how long
	its tags stay are set on its namespace.
</p>

{#if namespaces.length === 0}
	<div class="empty">
		{#if admin}
			<p>
				The registry has no namespace, so it refuses every push. Create the root namespace, with an
				empty prefix, to take every repository name, or one for each team.
			</p>
		{:else}
			<p>You have no grant in any namespace.</p>
		{/if}
	</div>
{:else}
	<div class="scroll">
		<table class="table">
			<thead>
				<tr>
					<th>Prefix</th>
					<th>You may</th>
					<th class="wide">Created</th>
				</tr>
			</thead>
			<tbody>
				{#each namespaces as namespace (namespace.id)}
					<tr>
						<td>
							<a class="prefix mono" href={`/namespaces/${namespace.id}`}>
								{namespace.prefix || '(root)'}
							</a>
							{#if namespace.visibility === 'public'}<span class="chip">public</span>{/if}
						</td>
						<td>
							<div class="chips">
								{#each namespace.permissions as permission (permission)}
									<span class="chip">{permission}</span>
								{/each}
							</div>
						</td>
						<td class="wide muted"><Time at={namespace.created_at} /></td>
					</tr>
				{/each}
			</tbody>
		</table>
	</div>
{/if}

<style>
	.intro {
		max-width: 48rem;
		margin: 0.75rem 0 1.25rem;
	}

	.prefix {
		font-weight: 500;
		margin-right: 0.4rem;
		overflow-wrap: anywhere;
	}
</style>
