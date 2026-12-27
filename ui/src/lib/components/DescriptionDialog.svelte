<script lang="ts">
	import { untrack } from 'svelte';
	import { api } from '#lib/api.js';
	import Dialog from '#lib/components/Dialog.svelte';
	import Field from '#lib/components/Field.svelte';
	import type { Done } from '#lib/dialogs.svelte.js';
	import { coded } from '#lib/phrase.js';
	import { MAX_DESCRIPTION, descriptionLength } from '#lib/repositories.js';
	import type { Repository } from '#lib/types.js';

	let {
		repository,
		onstored
	}: {
		repository: Pick<Repository, 'name' | 'description'>;
		/** Called with the repository as the API has it once its description is stored. */
		onstored: (repository: Repository) => void | Promise<void>;
	} = $props();

	let name = $derived(coded(repository.name));
	let entered = $state(untrack(() => repository.description));
	let length = $derived(descriptionLength(entered));

	async function submit(): Promise<Done> {
		const stored = await api<Repository>(fetch, `/api/v1/repositories/${repository.name}`, {
			method: 'PATCH',
			body: JSON.stringify({ description: entered })
		});
		await onstored(stored);
		const did = stored.description === '' ? 'Removed' : 'Saved';
		return { said: [`${did} the description of `, name] };
	}
</script>

<Dialog
	title={[
		repository.description === '' ? 'Add a description of ' : 'Edit the description of ',
		name
	]}
	action="Save"
	{submit}
>
	<Field label="Description">
		{#snippet control(attributes)}
			<textarea {...attributes} name="description" rows="8" bind:value={entered}></textarea>
		{/snippet}
		{#snippet hint()}
			Plain text, in which a URL becomes a link.
			<span class={{ error: length > MAX_DESCRIPTION }}>
				{length} of {MAX_DESCRIPTION} characters.
			</span>
		{/snippet}
	</Field>
	<p class="hint">The activity keeps earlier texts, for whoever may pull from the repository.</p>
</Dialog>
