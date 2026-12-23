<script lang="ts">
	import { page } from '$app/state';
	import TokenList from '#lib/components/TokenList.svelte';
	import { titleOf } from '#lib/title.js';
	import type { PageProps } from './$types';

	let { data }: PageProps = $props();
</script>

<svelte:head>
	<title>{titleOf('Your tokens')}</title>
</svelte:head>

<h1>Your tokens</h1>
<p class="muted intro">
	A client such as docker or helm logs in to the registry with your name and an access token as the
	password. A token also signs in to this UI and calls the API, as
	<code>Authorization: Bearer</code>.
</p>

{#if data.viewer}
	{#key data.viewer.id}
		<TokenList owner={data.viewer} tokens={data.tokens} own creates registry={page.url.host} />
	{/key}
	{#if data.viewer.admin}
		<p class="hint">
			The tokens of a robot are on its page, under <a href="/principals">Principals</a>.
		</p>
	{/if}
{/if}

<style>
	.intro {
		max-width: 48rem;
		margin-bottom: 1.25rem;
	}
</style>
