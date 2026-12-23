<script lang="ts">
	import { page } from '$app/state';
	import TokenList from '#lib/components/TokenList.svelte';
	import type { PageProps } from './$types';

	let { data }: PageProps = $props();

	let principal = $derived(data.principal);
	let self = $derived(data.viewer?.id === principal.id);
</script>

<section>
	<h2>{self ? 'Your tokens' : 'Tokens'}</h2>
	<p class="hint">
		{#if self}
			A client such as docker or helm logs in to the registry with your name and an access token as
			the password. A token also signs in to this UI and calls the API, as
			<code>Authorization: Bearer</code>.
		{:else if principal.kind === 'user'}
			A user creates their own tokens. You may delete them.
		{:else}
			A client logs in to the registry with the name of the robot and an access token as the
			password.
		{/if}
	</p>
	<TokenList
		owner={principal}
		tokens={data.tokens}
		own={self}
		creates={self || principal.kind === 'robot'}
		registry={page.url.host}
	/>
</section>

<style>
	h2 {
		margin-top: 1.4rem;
	}

	.hint {
		max-width: 48rem;
		margin: 0 0 0.75rem;
	}
</style>
