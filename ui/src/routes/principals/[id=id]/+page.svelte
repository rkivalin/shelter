<script lang="ts">
	import { goto } from '$app/navigation';
	import { page } from '$app/state';
	import { api } from '#lib/api.js';
	import Confirm from '#lib/components/Confirm.svelte';
	import Problem from '#lib/components/Problem.svelte';
	import Time from '#lib/components/Time.svelte';
	import TokenList from '#lib/components/TokenList.svelte';
	import { ALLOWS, given } from '#lib/permissions.js';
	import { named, type Phrase } from '#lib/phrase.js';
	import { status } from '#lib/status.svelte.js';
	import type { Principal } from '#lib/types.js';
	import type { PageProps } from './$types';

	let { data }: PageProps = $props();

	let principal = $derived(data.principal);
	let self = $derived(data.viewer?.id === principal.id);
	let globalAdmin = $derived(data.viewer?.admin === true);
	let changes = $derived(globalAdmin && !self && !principal.managed);
	let partial = $derived(!globalAdmin && !self);

	let failed = $state<unknown>(null);

	async function update(change: { admin?: boolean; disabled?: boolean }, said: Phrase) {
		failed = null;
		status.clear();
		try {
			principal = await api<Principal>(fetch, `/api/v1/principals/${principal.id}`, {
				method: 'PATCH',
				body: JSON.stringify(change)
			});
			status.say(said);
		} catch (err) {
			failed = err;
		}
	}

	async function remove() {
		const { kind, name } = principal;
		failed = null;
		status.clear();
		try {
			await api(fetch, `/api/v1/principals/${principal.id}`, { method: 'DELETE' });
			await goto('/principals');
			status.say([`Deleted the ${kind} `, named(name)]);
		} catch (err) {
			failed = err;
		}
	}
</script>

<svelte:head>
	<title>{principal.name} · Principals · shelter</title>
</svelte:head>

{#if globalAdmin || !self}
	<div class="crumbs"><a href="/principals">Principals</a></div>
{/if}
<div class="title">
	<h1>{principal.name}</h1>
	{#if principal.admin}<span class="chip strong">admin</span>{/if}
	{#if principal.disabled}<span class="chip">disabled</span>{/if}
	{#if principal.managed}<span class="chip">managed</span>{/if}
	{#if self}<span class="chip">you</span>{/if}
</div>

<dl class="facts">
	<dt>Kind</dt>
	<dd>
		{principal.kind === 'user' ? 'User, who signs in through single sign-on' : 'Robot'}
	</dd>
	<dt>Global admin</dt>
	<dd>{principal.admin ? 'Yes: may do everything in every namespace' : 'No'}</dd>
	<dt>State</dt>
	<dd>{principal.disabled ? 'Disabled: logs in nowhere' : 'Enabled'}</dd>
	<dt>Created</dt>
	<dd><Time at={principal.created_at} /></dd>
</dl>

{#if principal.managed}
	<p class="notice managed">
		The principals file manages this robot: it says whether the robot is a global admin, and the
		robot is enabled while the file has it. Its grants are edited in the namespaces.
	</p>
{/if}

{#if self}
	<p class="hint own">No principal changes itself: a global admin does.</p>
{/if}

<section>
	<h2>Grants</h2>
	{#if partial}
		<p class="hint">You see its grants in the namespaces that you administer only.</p>
	{/if}
	{#if principal.disabled}
		<p class="hint">It is disabled: its grants allow it nothing until it is enabled again.</p>
	{/if}
	{#if data.grants.length === 0}
		<p class="muted">
			{#if self}
				You have no grant in any namespace.
			{:else if partial}
				It has no grant in a namespace that you administer.
			{:else}
				It has no grant in any namespace.
			{/if}
		</p>
	{:else}
		<div class="scroll">
			<table class="table">
				<thead>
					<tr>
						<th>Namespace</th>
						<th>Permissions</th>
					</tr>
				</thead>
				<tbody>
					{#each data.grants as grant (grant.namespace.id)}
						<tr>
							<td>
								<a class="prefix mono" href={`/namespaces/${grant.namespace.id}`}>
									{grant.namespace.prefix || '(root)'}
								</a>
								{#if grant.namespace.visibility === 'public'}<span class="chip">public</span>{/if}
							</td>
							<td>
								<div class="chips">
									{#each given(grant.permissions) as permission (permission)}
										<span class="chip" title={ALLOWS[permission]}>{permission}</span>
									{/each}
								</div>
							</td>
						</tr>
					{/each}
				</tbody>
			</table>
		</div>
		<p class="hint">
			A grant is changed on the page of its namespace, by an admin of the namespace.
		</p>
	{/if}
	{#if principal.admin}
		<p class="hint">
			As a global admin {self ? 'you may' : 'it may'} do everything in every namespace all the same.
		</p>
	{/if}
</section>

{#if globalAdmin && !self}
	<section>
		<h2>Access</h2>
		{#if changes}
			<div class="change">
				{#if principal.disabled}
					<p>Enabling it lets it log in again. The sessions it had stay ended.</p>
					<Confirm
						label="Enable"
						question={`Let ${principal.name} log in again?`}
						onconfirm={() => update({ disabled: false }, ['Enabled ', named(principal.name)])}
					/>
				{:else}
					<p>
						Disabling it ends its sessions in the UI and its access to the API at once, and its
						access to the registry when its clients next ask for a registry token, within 5 minutes.
					</p>
					<Confirm
						label="Disable"
						question={`Keep ${principal.name} from logging in?`}
						danger
						onconfirm={() => update({ disabled: true }, ['Disabled ', named(principal.name)])}
					/>
				{/if}
			</div>
			<div class="change">
				{#if principal.admin}
					<p>
						A principal that is no longer a global admin keeps what its grants allow.
						{#if principal.kind === 'user'}
							A user named by <code>bootstrap_admin</code> in the configuration becomes one again at their
							next sign-in.
						{/if}
					</p>
					<Confirm
						label="Remove global admin"
						question={`Take the global admin flag from ${principal.name}?`}
						danger
						onconfirm={() =>
							update({ admin: false }, [named(principal.name), ' is no longer a global admin'])}
					/>
				{:else}
					<p>A global admin may do everything in every namespace, and manage every principal.</p>
					<Confirm
						label="Make global admin"
						question={`Let ${principal.name} do everything in the registry?`}
						onconfirm={() =>
							update({ admin: true }, ['Made ', named(principal.name), ' a global admin'])}
					/>
				{/if}
			</div>
		{/if}
		<div class="change">
			{#if principal.managed && !principal.disabled}
				<p class="muted">The robot can be deleted once it has left the principals file.</p>
			{:else}
				<p>
					Deleting it deletes its tokens and grants too.
					{#if principal.kind === 'user'}
						A user who signs in again comes back as a new principal, without grants: disable a user
						to keep them out.
					{/if}
				</p>
				<Confirm
					label="Delete"
					question={`Delete ${principal.name} with its tokens and grants?`}
					danger
					onconfirm={remove}
				/>
			{/if}
		</div>
		{#if failed}<Problem error={failed} />{/if}
	</section>
{/if}

{#if data.tokens !== null && data.viewer}
	<section>
		<h2>Access tokens</h2>
		{#key principal.id}
			<TokenList
				owner={principal}
				tokens={data.tokens}
				own={self}
				creates={self || principal.kind === 'robot'}
				registry={page.url.host}
			/>
		{/key}
		{#if !self && principal.kind === 'user'}
			<p class="hint">A user creates their own tokens. You may delete them.</p>
		{/if}
	</section>
{/if}

<style>
	.title {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		gap: 0.6rem;
		margin-bottom: 1rem;
	}

	.managed {
		margin-top: 1.25rem;
		max-width: 48rem;
	}

	.own {
		margin-top: 1rem;
	}

	.prefix {
		font-weight: 500;
		margin-right: 0.4rem;
		overflow-wrap: anywhere;
	}

	.change {
		max-width: 48rem;
		margin-bottom: 1.25rem;
	}

	.change p {
		margin-bottom: 0.5rem;
	}
</style>
