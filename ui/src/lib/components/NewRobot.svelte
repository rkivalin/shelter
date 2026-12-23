<script lang="ts">
	import { api, refusal } from '#lib/api.js';
	import Dialog from '#lib/components/Dialog.svelte';
	import Field from '#lib/components/Field.svelte';
	import type { Done } from '#lib/dialogs.svelte.js';
	import { named, type Phrase } from '#lib/phrase.js';
	import type { Principal } from '#lib/types.js';

	let entered = $state('');
	let admin = $state(false);
	let wrong = $state.raw<Phrase | null>(null);

	async function submit(): Promise<Done | null> {
		const name = entered.trim();
		wrong = name === '' ? ['Write a name for the robot.'] : null;
		if (wrong !== null) {
			return null;
		}
		try {
			const { id } = await api<Principal>(fetch, '/api/v1/principals', {
				method: 'POST',
				body: JSON.stringify({ name, admin })
			});
			return { said: ['Created the robot ', named(name)], path: `/principals/${id}` };
		} catch (err) {
			wrong = refusal(err, {
				400: ['Write a name of at most 255 characters, without a colon or a control character.'],
				409: [named(name), ' exists already. Choose another name.']
			});
			return null;
		}
	}
</script>

<Dialog title={['New robot']} action="Create robot" {submit}>
	<Field label="Name" {wrong}>
		{#snippet control(attributes)}
			<input
				{...attributes}
				name="robot"
				bind:value={entered}
				oninput={() => (wrong = null)}
				placeholder="deploy"
				autocomplete="off"
				autocapitalize="none"
				spellcheck="false"
				aria-required="true"
			/>
		{/snippet}
		{#snippet hint()}Clients log in with it, so it can't have a colon.{/snippet}
	</Field>
	<label class="choice">
		<input type="checkbox" name="admin" bind:checked={admin} />
		<span>
			Global admin
			<span class="hint"> May do everything in every namespace, and manage every principal. </span>
		</span>
	</label>
	<p class="hint">Its page then gives it grants and the tokens that it logs in with.</p>
</Dialog>
