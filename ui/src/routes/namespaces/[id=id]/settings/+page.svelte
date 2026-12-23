<script lang="ts">
	import { refreshAll } from '$app/navigation';
	import { api } from '#lib/api.js';
	import { ask } from '#lib/ask.js';
	import { namespaceNamed } from '#lib/phrase.js';
	import type { Visibility } from '#lib/types.js';
	import type { PageProps } from './$types';

	let { data }: PageProps = $props();

	let namespace = $derived(data.namespace);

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
				await api(fetch, `/api/v1/namespaces/${namespace.id}`, {
					method: 'PATCH',
					body: JSON.stringify({ visibility })
				});
				await refreshAll();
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

<section class="block">
	<h2>Visibility</h2>
	{#if namespace.visibility === 'public'}
		<p>Public: anyone may pull from the repositories here, without signing in.</p>
	{:else}
		<p>Private: only the principals with a grant here, and global admins, may pull.</p>
	{/if}
	<button type="button" class="button" onclick={(event) => askVisibility(event.currentTarget)}>
		{namespace.visibility === 'public' ? 'Make private' : 'Make public'}
	</button>
</section>

{#if data.viewer?.admin}
	<section class="block">
		<h2>Delete the namespace</h2>
		<p>
			Deletes its grants and its retention rules, for good. Its repositories move to the namespace
			that takes them next.
		</p>
		<button type="button" class="button danger" onclick={(event) => askDelete(event.currentTarget)}>
			Delete namespace
		</button>
	</section>
{/if}
