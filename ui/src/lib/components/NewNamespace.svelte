<script lang="ts">
	import { api, refusal } from '#lib/api.js';
	import Dialog from '#lib/components/Dialog.svelte';
	import Field from '#lib/components/Field.svelte';
	import Words from '#lib/components/Words.svelte';
	import type { Done } from '#lib/dialogs.svelte.js';
	import { takes } from '#lib/namespaces.js';
	import { namespaceNamed, type Phrase } from '#lib/phrase.js';
	import type { Namespace, Visibility } from '#lib/types.js';

	let entered = $state('');
	let visibility = $state<Visibility>('private');
	let wrong = $state.raw<Phrase | null>(null);

	async function submit(): Promise<Done | null> {
		const prefix = entered.trim();
		wrong = null;
		try {
			const { id } = await api<Namespace>(fetch, '/api/v1/namespaces', {
				method: 'POST',
				body: JSON.stringify({ prefix, visibility })
			});
			return {
				said: ['Created the namespace ', namespaceNamed(prefix)],
				path: `/namespaces/${id}`
			};
		} catch (err) {
			wrong = refusal(err, {
				400: [
					'Write a prefix such as ',
					namespaceNamed('team/'),
					' or ',
					namespaceNamed('team/app'),
					': lower case letters and digits, with . _ - or / between them, and no longer than a repository name may be.'
				],
				409: ['The namespace ', namespaceNamed(prefix), ' exists already. Choose another prefix.']
			});
			return null;
		}
	}
</script>

<Dialog title={['New namespace']} action="Create namespace" {submit}>
	<Field label="Prefix" {wrong}>
		{#snippet control(attributes)}
			<input
				{...attributes}
				name="prefix"
				class="mono"
				bind:value={entered}
				oninput={() => (wrong = null)}
				placeholder="team/"
				autocomplete="off"
				autocapitalize="none"
				spellcheck="false"
			/>
		{/snippet}
		{#snippet hint()}<Words phrase={takes(entered.trim())} />{/snippet}
	</Field>
	<fieldset class="field">
		<legend>Visibility</legend>
		<label class="choice">
			<input type="radio" name="visibility" value="private" bind:group={visibility} />
			<span>
				Private
				<span class="hint">Only the principals with a grant may pull.</span>
			</span>
		</label>
		<label class="choice">
			<input type="radio" name="visibility" value="public" bind:group={visibility} />
			<span>
				Public
				<span class="hint">Anyone may pull, without signing in.</span>
			</span>
		</label>
	</fieldset>
	<p class="hint">
		The repositories that the new namespace matches best move into it, away from the grants and
		rules they had.
	</p>
</Dialog>
