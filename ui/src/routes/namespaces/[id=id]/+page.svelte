<script lang="ts">
	import { goto } from '$app/navigation';
	import { api } from '#lib/api.js';
	import Confirm from '#lib/components/Confirm.svelte';
	import GrantsEditor from '#lib/components/GrantsEditor.svelte';
	import Problem from '#lib/components/Problem.svelte';
	import RetentionEditor from '#lib/components/RetentionEditor.svelte';
	import Time from '#lib/components/Time.svelte';
	import { namespaceNamed } from '#lib/phrase.js';
	import { status } from '#lib/status.svelte.js';
	import type { Namespace, Visibility } from '#lib/types.js';
	import type { PageProps } from './$types';

	let { data }: PageProps = $props();

	let namespace = $derived(data.namespace);
	let name = $derived(namespace.prefix || '(root)');
	let globalAdmin = $derived(data.viewer?.admin === true);

	let visibilityFailed = $state<unknown>(null);
	let deleteFailed = $state<unknown>(null);

	async function setVisibility(visibility: Visibility) {
		visibilityFailed = null;
		status.clear();
		try {
			namespace = await api<Namespace>(fetch, `/api/v1/namespaces/${namespace.id}`, {
				method: 'PATCH',
				body: JSON.stringify({ visibility })
			});
			status.say(['Made ', namespaceNamed(namespace.prefix), ` ${namespace.visibility}`]);
		} catch (err) {
			visibilityFailed = err;
		}
	}

	async function remove() {
		const { prefix } = namespace;
		deleteFailed = null;
		status.clear();
		try {
			await api(fetch, `/api/v1/namespaces/${namespace.id}`, { method: 'DELETE' });
			await goto('/namespaces');
			status.say(['Deleted the namespace ', namespaceNamed(prefix)]);
		} catch (err) {
			deleteFailed = err;
		}
	}
</script>

<svelte:head>
	<title>{name} · Namespaces · shelter</title>
</svelte:head>

<div class="crumbs"><a href="/namespaces">Namespaces</a></div>
<div class="title">
	<h1 class="prefix">{name}</h1>
	<span class="chip" class:strong={namespace.visibility === 'public'}>{namespace.visibility}</span>
</div>
<p class="muted summary">
	{#if namespace.prefix === ''}
		The root namespace takes the repositories that no other namespace does.
	{:else if namespace.prefix.endsWith('/')}
		Takes the repositories whose names begin with <code>{namespace.prefix}</code>, unless a longer
		prefix does.
	{:else}
		Takes the repository <code>{namespace.prefix}</code>.
	{/if}
	Created <Time at={namespace.created_at} />. You may {namespace.permissions.join(', ')}.
</p>

{#if data.administered && data.viewer}
	{#key namespace.id}
		<section>
			<h2>Visibility</h2>
			{#if namespace.visibility === 'public'}
				<p>Public: anyone may pull from the repositories here, without signing in.</p>
				<Confirm
					label="Make private"
					question="Only the principals with a grant here, and global admins, will pull from these repositories."
					onconfirm={() => setVisibility('private')}
				/>
			{:else}
				<p>Private: only the principals with a grant here, and global admins, may pull.</p>
				<Confirm
					label="Make public"
					question="Anyone will pull from these repositories, without signing in, and see them in the catalog."
					onconfirm={() => setVisibility('public')}
				/>
			{/if}
			<p class="hint">Clients learn of the change when they next ask for a registry token.</p>
			{#if visibilityFailed}<Problem error={visibilityFailed} />{/if}
		</section>

		<section>
			<h2>Grants</h2>
			<GrantsEditor
				{namespace}
				grants={data.administered.grants}
				principals={data.administered.principals}
				viewer={data.viewer}
			/>
		</section>

		<section>
			<h2>Retention</h2>
			<RetentionEditor {namespace} rules={data.administered.rules} />
		</section>
	{/key}
{/if}

{#if globalAdmin}
	<section>
		<h2>Delete</h2>
		<p>
			Deleting the namespace deletes its grants and retention rules. Its repositories move to the
			namespace that takes them next, and without one it can't be deleted.
		</p>
		<Confirm
			label="Delete namespace"
			question={`Delete ${name} with its grants and rules?`}
			danger
			onconfirm={remove}
		/>
		{#if deleteFailed}<Problem error={deleteFailed} />{/if}
	</section>
{/if}

<style>
	.title {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		gap: 0.6rem;
	}

	.prefix {
		font-family: var(--mono);
	}

	.summary {
		margin-top: 0.4rem;
		max-width: 48rem;
	}

	section {
		margin-top: 0.5rem;
	}
</style>
