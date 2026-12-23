<script lang="ts">
	import { refreshAll } from '$app/navigation';
	import { page } from '$app/state';
	import Command from '#lib/components/Command.svelte';
	import Dialog from '#lib/components/Dialog.svelte';
	import type { Done } from '#lib/dialogs.svelte.js';
	import { named } from '#lib/phrase.js';
	import { loginCommand } from '#lib/tokens.js';
	import type { CreatedToken } from '#lib/types.js';

	let {
		token,
		owner
	}: {
		/** The token that was just created. */
		token: CreatedToken;
		/** The name of its principal. */
		owner: string;
	} = $props();

	const id = $props.id();

	async function submit(): Promise<Done> {
		await refreshAll();
		return { said: ['Created the token ', named(token.name)] };
	}
</script>

<Dialog
	title={['The token ', named(`“${token.name}”`)]}
	action="Done"
	broad
	locked
	lost="The token isn't shown again. If you haven't copied it, delete it and create another."
	described={`${id}-once`}
	{submit}
>
	<div class="whole">
		<p id={`${id}-once`}><strong>It is shown only this once: copy it now.</strong></p>
		<Command command={token.token} what="the token" />
		<p>Log in to the registry with it as the password:</p>
		<Command command={loginCommand(page.url.host, owner)} what="the command" />
	</div>
</Dialog>

<style>
	p {
		margin: 1rem 0 0.5rem;
	}

	p:first-child {
		margin-top: 0;
	}

	.whole :global(code) {
		white-space: pre-wrap;
		overflow-wrap: anywhere;
	}
</style>
