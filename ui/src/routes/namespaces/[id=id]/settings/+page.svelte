<script lang="ts">
	import { refreshAll } from '$app/navigation';
	import { api, ApiError } from '#lib/api.js';
	import { ask } from '#lib/ask.js';
	import NeededNamespace from '#lib/components/NeededNamespace.svelte';
	import { dialogs } from '#lib/dialogs.svelte.js';
	import { afterDeleting, afterMaking, isNeeded } from '#lib/namespaces.js';
	import { namespaceNamed } from '#lib/phrase.js';
	import type { Visibility } from '#lib/types.js';
	import type { PageProps } from './$types';

	let { data }: PageProps = $props();

	let namespace = $derived(data.namespace);

	function askVisibility(button: HTMLButtonElement) {
		const { id, prefix } = namespace;
		const where = namespaceNamed(prefix);
		const visibility: Visibility = namespace.visibility === 'public' ? 'private' : 'public';
		ask(button, {
			title: ['Make ', where, ` ${visibility}?`],
			text: afterMaking(visibility, namespace.repositories ?? 0),
			action: `Make ${visibility}`,
			async run() {
				await api(fetch, `/api/v1/namespaces/${id}`, {
					method: 'PATCH',
					body: JSON.stringify({ visibility })
				});
				await refreshAll();
				return { said: ['Made ', where, ` ${visibility}`] };
			}
		});
	}

	/** Opens the dialog that says why the namespace can't be deleted, for the press of `button` or in place of the question. */
	function showNeeded(button?: HTMLButtonElement) {
		const { prefix, repositories } = namespace;
		const props = { prefix, repositories: data.needing, total: repositories ?? 0 };
		dialogs.open(NeededNamespace, props, button);
	}

	function askDelete(button: HTMLButtonElement) {
		const { id, prefix } = namespace;
		if (isNeeded(namespace)) {
			showNeeded(button);
			return;
		}
		const where = namespaceNamed(prefix);
		ask(button, {
			title: ['Delete the namespace ', where, '?'],
			text: afterDeleting(namespace, data.grants, data.outerVisibility),
			action: 'Delete namespace',
			danger: true,
			async run() {
				try {
					await api(fetch, `/api/v1/namespaces/${id}`, { method: 'DELETE' });
				} catch (err) {
					if (err instanceof ApiError && err.status === 409) {
						await refreshAll();
						if (isNeeded(namespace)) {
							showNeeded();
							return null;
						}
					}
					throw err;
				}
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
