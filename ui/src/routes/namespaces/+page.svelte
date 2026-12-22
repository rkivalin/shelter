<script lang="ts">
	import { goto } from '$app/navigation';
	import { api } from '#lib/api.js';
	import Problem from '#lib/components/Problem.svelte';
	import Time from '#lib/components/Time.svelte';
	import { namespaceNamed } from '#lib/phrase.js';
	import { status } from '#lib/status.svelte.js';
	import type { Namespace, Visibility } from '#lib/types.js';
	import type { PageProps } from './$types';

	let { data }: PageProps = $props();

	let namespaces = $derived(data.list.namespaces);
	let admin = $derived(data.viewer?.admin === true);

	let prefix = $state('');
	let visibility = $state<Visibility>('private');
	let pending = $state(false);
	let failed = $state<unknown>(null);

	async function create(event: SubmitEvent) {
		event.preventDefault();
		pending = true;
		failed = null;
		status.clear();
		try {
			const created = await api<Namespace>(fetch, '/api/v1/namespaces', {
				method: 'POST',
				body: JSON.stringify({ prefix, visibility })
			});
			await goto(`/namespaces/${created.id}`);
			status.say(['Created the namespace ', namespaceNamed(created.prefix)]);
		} catch (err) {
			failed = err;
		} finally {
			pending = false;
		}
	}
</script>

<svelte:head>
	<title>Namespaces · shelter</title>
</svelte:head>

<h1>Namespaces</h1>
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

{#if admin}
	<section>
		<h2>Create a namespace</h2>
		<form onsubmit={create}>
			<label for="prefix">Prefix</label>
			<input
				id="prefix"
				class="mono"
				bind:value={prefix}
				placeholder="team/"
				autocomplete="off"
				spellcheck="false"
				aria-describedby="prefix-hint"
			/>
			<p class="hint" id="prefix-hint">
				A prefix that ends in <code>/</code>, as <code>team/</code>, takes the repositories under
				it. A repository name, as <code>tools</code>, takes that repository alone. An empty prefix
				makes the root namespace, which takes every name. The repositories that the new namespace
				matches best move into it, away from the grants and rules they had.
			</p>
			<label for="visibility">Visibility</label>
			<select id="visibility" bind:value={visibility}>
				<option value="private">Private: only the principals with a grant may pull</option>
				<option value="public">Public: anyone may pull, without signing in</option>
			</select>
			<div class="actions">
				<button class="button primary" type="submit" disabled={pending}>Create namespace</button>
			</div>
			{#if failed}<Problem error={failed} />{/if}
		</form>
	</section>
{/if}

<style>
	.intro {
		max-width: 48rem;
		margin-bottom: 1.25rem;
	}

	.prefix {
		font-weight: 500;
		margin-right: 0.4rem;
		overflow-wrap: anywhere;
	}

	form {
		max-width: 36rem;
	}
</style>
