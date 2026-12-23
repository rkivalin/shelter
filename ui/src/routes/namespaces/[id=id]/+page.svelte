<script lang="ts">
	import { api } from '#lib/api.js';
	import { ask } from '#lib/ask.js';
	import Crumbs from '#lib/components/Crumbs.svelte';
	import GrantsEditor from '#lib/components/GrantsEditor.svelte';
	import RetentionEditor from '#lib/components/RetentionEditor.svelte';
	import Time from '#lib/components/Time.svelte';
	import { namespaceNamed } from '#lib/phrase.js';
	import { NAMESPACES } from '#lib/sections.js';
	import { titleOf } from '#lib/title.js';
	import type { Namespace, Visibility } from '#lib/types.js';
	import type { PageProps } from './$types';

	let { data }: PageProps = $props();

	let namespace = $derived(data.namespace);
	let name = $derived(namespace.prefix || '(root)');
	let globalAdmin = $derived(data.viewer?.admin === true);

	function askVisibility(button: HTMLButtonElement) {
		const where = namespaceNamed(namespace.prefix);
		const visibility: Visibility = namespace.visibility === 'public' ? 'private' : 'public';
		ask(button, {
			title: ['Make ', where, ` ${visibility}?`],
			text:
				visibility === 'public'
					? [
							'Anyone may then pull from its repositories without signing in, and sees them in the list of repositories.',
							'You can make it private again. What was pulled until then stays with whoever pulled it.'
						]
					: [
							'Only the principals with a grant here, and global admins, may pull from then on. Clients learn of it when they next ask for a registry token, within 5 minutes.'
						],
			action: `Make ${visibility}`,
			async run() {
				namespace = await api<Namespace>(fetch, `/api/v1/namespaces/${namespace.id}`, {
					method: 'PATCH',
					body: JSON.stringify({ visibility })
				});
				return { said: ['Made ', where, ` ${visibility}`] };
			}
		});
	}

	function askDelete(button: HTMLButtonElement) {
		const where = namespaceNamed(namespace.prefix);
		ask(button, {
			title: ['Delete the namespace ', where, '?'],
			text: [
				'Its grants and its retention rules are deleted for good.',
				'Its repositories move to the namespace that takes them next, and the grants and the rules there apply to them from then on.'
			],
			action: 'Delete namespace',
			danger: true,
			async run() {
				await api(fetch, `/api/v1/namespaces/${namespace.id}`, { method: 'DELETE' });
				return { said: ['Deleted the namespace ', where], path: '/namespaces' };
			}
		});
	}
</script>

<svelte:head>
	<title>{titleOf(name, NAMESPACES)}</title>
</svelte:head>

<Crumbs crumbs={[NAMESPACES]} />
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
			{:else}
				<p>Private: only the principals with a grant here, and global admins, may pull.</p>
			{/if}
			<button type="button" class="button" onclick={(event) => askVisibility(event.currentTarget)}>
				{namespace.visibility === 'public' ? 'Make private' : 'Make public'}
			</button>
			<p class="hint">Clients learn of the change when they next ask for a registry token.</p>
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
		<button type="button" class="button danger" onclick={(event) => askDelete(event.currentTarget)}>
			Delete namespace
		</button>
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
