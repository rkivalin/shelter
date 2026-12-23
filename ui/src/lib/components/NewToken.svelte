<script lang="ts">
	import { api, refusal } from '#lib/api.js';
	import Dialog from '#lib/components/Dialog.svelte';
	import Field from '#lib/components/Field.svelte';
	import ShownToken from '#lib/components/ShownToken.svelte';
	import { dialogs } from '#lib/dialogs.svelte.js';
	import { named, type Phrase } from '#lib/phrase.js';
	import { DEFAULT_LIFETIME, LIFETIMES, expiresAt } from '#lib/tokens.js';
	import type { CreatedToken, Principal } from '#lib/types.js';

	let {
		owner,
		own
	}: {
		/** Whose token it is to be. */
		owner: Principal;
		/** Whether that is the viewer. */
		own: boolean;
	} = $props();

	let entered = $state('');
	let lifetime = $state(DEFAULT_LIFETIME);
	let wrong = $state.raw<Phrase | null>(null);

	async function submit(): Promise<null> {
		const name = entered.trim();
		wrong = name === '' ? ['Write a name for the token.'] : null;
		if (wrong !== null) {
			return null;
		}
		try {
			const token = await api<CreatedToken>(fetch, `/api/v1/principals/${owner.id}/tokens`, {
				method: 'POST',
				body: JSON.stringify({ name, expires_at: expiresAt(LIFETIMES[lifetime].days) })
			});
			dialogs.open(ShownToken, { token, owner: owner.name });
		} catch (err) {
			wrong = refusal(err, {
				400: ['Write a name of at most 255 characters, without a control character.'],
				409: [
					...(own ? ['You have'] : [named(owner.name), ' has']),
					' a token called ',
					named(name),
					' already. Choose another name.'
				]
			});
		}
		return null;
	}
</script>

<Dialog
	title={own ? ['New token'] : ['New token for ', named(owner.name)]}
	action="Create token"
	{submit}
>
	<Field label="Name" {wrong}>
		{#snippet control(attributes)}
			<input
				{...attributes}
				name="token"
				bind:value={entered}
				oninput={() => (wrong = null)}
				placeholder={own ? 'laptop' : 'deploy'}
				autocomplete="off"
				autocapitalize="none"
				spellcheck="false"
				aria-required="true"
			/>
		{/snippet}
		{#snippet hint()}What it is for, to tell it from the others.{/snippet}
	</Field>
	<Field label="Expires after">
		{#snippet control(attributes)}
			<select {...attributes} name="lifetime" bind:value={lifetime}>
				{#each LIFETIMES as { label }, index (label)}
					<option value={index}>{label}</option>
				{/each}
			</select>
		{/snippet}
	</Field>
</Dialog>
