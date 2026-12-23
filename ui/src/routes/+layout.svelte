<script lang="ts">
	import '../app.css';
	import Header from '#lib/components/Header.svelte';
	import Presses from '#lib/components/Presses.svelte';
	import StatusLine from '#lib/components/StatusLine.svelte';
	import { dialogs } from '#lib/dialogs.svelte.js';
	import type { LayoutProps } from './$types';

	let { data, children }: LayoutProps = $props();
</script>

<Header viewer={data.viewer} readsPrincipals={data.readsPrincipals} banner={data.banner} />

<StatusLine />

<main id="content">
	{@render children()}
</main>

<Presses />

{#key dialogs.opened}
	{#if dialogs.opened}
		{@const Opened = dialogs.opened.component}
		<Opened {...dialogs.opened.props} />
	{/if}
{/key}

<style>
	main:focus {
		outline: none;
	}

	main {
		flex: 1;
		width: 100%;
		max-width: 76rem;
		margin: 0 auto;
		padding: 0.3rem 1.25rem 3rem;
	}
</style>
