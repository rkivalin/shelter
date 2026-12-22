<script lang="ts">
	import { untrack } from 'svelte';
	import { refreshAll } from '$app/navigation';
	import { api } from '#lib/api.js';
	import { ask } from '#lib/ask.js';
	import Problem from '#lib/components/Problem.svelte';
	import { focusPlace, placeOf } from '#lib/focus.js';
	import { ALLOWS, PERMISSIONS, given, givenBy, lost, same, toggle } from '#lib/permissions.js';
	import { named, namespaceNamed, type Phrase } from '#lib/phrase.js';
	import { status } from '#lib/status.svelte.js';
	import type { Grant, Namespace, Permission, Principal } from '#lib/types.js';

	let {
		namespace,
		grants,
		principals,
		viewer
	}: {
		namespace: Namespace;
		grants: Grant[];
		principals: Principal[];
		viewer: Principal;
	} = $props();

	let base = $derived(`/api/v1/namespaces/${namespace.id}/grants`);

	// The editor owns the grants from here on, and its page makes a new one
	// for another namespace.
	let saved = $state(untrack(() => grants));
	let drafts = $state<Record<number, Permission[]>>({});
	let busy = $state<number | null>(null);
	let failures = $state<Record<number, unknown>>({});

	let chosen = $state<number | null>(null);
	let adding = $state<Permission[]>(['pull']);
	let addFailed = $state<unknown>(null);

	let ungranted = $derived(
		principals.filter((principal) => !saved.some((grant) => grant.principal.id === principal.id))
	);

	function byName(a: Grant, b: Grant): number {
		return a.principal.name < b.principal.name ? -1 : 1;
	}

	function holds(grant: Grant): Permission[] {
		return drafts[grant.principal.id] ?? grant.permissions;
	}

	function edit(grant: Grant, permission: Permission, on: boolean) {
		const id = grant.principal.id;
		const draft = toggle(holds(grant), permission, on);
		if (same(draft, grant.permissions)) {
			delete drafts[id];
		} else {
			drafts[id] = draft;
		}
	}

	// A namespace admin who changes their own grant may no longer see the
	// editor.
	async function changedOwn(id: number) {
		if (id === viewer.id && !viewer.admin) {
			await refreshAll();
		}
	}

	async function put(id: number, permissions: Permission[]): Promise<Grant> {
		return api<Grant>(fetch, `${base}/${id}`, {
			method: 'PUT',
			body: JSON.stringify({ permissions })
		});
	}

	async function save(button: HTMLButtonElement, grant: Grant) {
		const place = placeOf(button);
		const id = grant.principal.id;
		busy = id;
		delete failures[id];
		status.clear();
		try {
			const answer = await put(id, holds(grant));
			saved = saved.map((each) => (each.principal.id === id ? answer : each));
			delete drafts[id];
			await changedOwn(id);
			status.say([
				'Saved the grant of ',
				named(answer.principal.name),
				' in ',
				namespaceNamed(namespace.prefix)
			]);
		} catch (err) {
			failures[id] = err;
		} finally {
			busy = null;
			await focusPlace(place);
		}
	}

	function afterRemoving(grant: Grant): Phrase {
		const { id, name } = grant.principal;
		const admin = principals.some((principal) => principal.id === id && principal.admin);
		const verbs = lost(grant.permissions, namespace.visibility);
		if (id === viewer.id && viewer.admin) {
			return ['As a global admin you may do everything here without it.'];
		}
		if (admin) {
			return ['As a global admin, ', named(name), ' may do everything here without it.'];
		}
		if (verbs === null) {
			return [named(name), ' may still pull here, as anyone may. You can give the grant back.'];
		}
		if (id === viewer.id) {
			return [
				`You may no longer ${verbs} here, and an admin of the namespace has to give the grant back.`
			];
		}
		return [
			named(name),
			` may no longer ${verbs} here. A client that is logged in learns of it within 5 minutes. You can give the grant back.`
		];
	}

	function askRemove(button: HTMLButtonElement, grant: Grant) {
		const { id, name } = grant.principal;
		const where = namespaceNamed(namespace.prefix);
		ask(button, {
			title:
				id === viewer.id
					? ['Remove your own grant in ', where, '?']
					: ['Remove the grant of ', named(name), ' in ', where, '?'],
			text: [afterRemoving(grant)],
			action: 'Remove grant',
			async run() {
				await api(fetch, `${base}/${id}`, { method: 'DELETE' });
				const said: Phrase = ['Removed the grant of ', named(name), ' in ', where];
				if (id === viewer.id && !viewer.admin) {
					return { said, path: '/namespaces' };
				}
				saved = saved.filter((each) => each.principal.id !== id);
				delete failures[id];
				return { said };
			}
		});
	}

	async function add(event: SubmitEvent) {
		event.preventDefault();
		if (chosen === null) {
			return;
		}
		const id = chosen;
		const place = placeOf(event.submitter as HTMLButtonElement);
		busy = id;
		addFailed = null;
		status.clear();
		try {
			const answer = await put(id, adding);
			saved = [...saved.filter((each) => each.principal.id !== id), answer].sort(byName);
			chosen = null;
			adding = ['pull'];
			await changedOwn(answer.principal.id);
			status.say([
				'Granted ',
				named(answer.principal.name),
				' in ',
				namespaceNamed(namespace.prefix)
			]);
		} catch (err) {
			addFailed = err;
		} finally {
			busy = null;
			await focusPlace(place);
		}
	}
</script>

{#snippet boxes(
	name: string,
	permissions: Permission[],
	onchange: (permission: Permission, on: boolean) => void,
	disabled: boolean
)}
	{#each PERMISSIONS as permission (permission)}
		{@const by = givenBy(permission, permissions)}
		<td class="box">
			<input
				type="checkbox"
				aria-label={`${permission} for ${name}`}
				title={by === null ? ALLOWS[permission] : `${by} includes ${permission}`}
				checked={given(permissions).includes(permission)}
				disabled={disabled || by !== null}
				onchange={(event) => onchange(permission, event.currentTarget.checked)}
			/>
		</td>
	{/each}
{/snippet}

{#if saved.length === 0}
	<p class="muted">
		No principal has a grant here. Global admins may do everything in the namespace all the same.
	</p>
{:else}
	<div class="scroll">
		<table class="table">
			<thead>
				<tr>
					<th>Principal</th>
					{#each PERMISSIONS as permission (permission)}
						<th class="box">{permission}</th>
					{/each}
					<th><span class="offscreen">Changes</span></th>
				</tr>
			</thead>
			<tbody>
				{#each saved as grant (grant.principal.id)}
					{@const id = grant.principal.id}
					{@const draft = drafts[id]}
					<tr class:noted={(draft !== undefined && draft.length === 0) || failures[id]}>
						<td class="who">
							<a href={`/principals/${id}`}>{grant.principal.name}</a>
							<span class="chip">{grant.principal.kind}</span>
							{#if id === viewer.id}<span class="chip">you</span>{/if}
						</td>
						{@render boxes(
							grant.principal.name,
							holds(grant),
							(permission, on) => edit(grant, permission, on),
							busy === id
						)}
						<td class="changes">
							<div class="buttons">
								{#if draft !== undefined}
									<button
										type="button"
										class="button primary"
										aria-label={`Save the grant of ${grant.principal.name}`}
										onclick={(event) => save(event.currentTarget, grant)}
										disabled={busy === id || draft.length === 0}
									>
										Save
									</button>
									<button
										type="button"
										class="button"
										aria-label={`Undo the changes to the grant of ${grant.principal.name}`}
										onclick={() => delete drafts[id]}
										disabled={busy === id}
									>
										Undo
									</button>
								{:else}
									<button
										type="button"
										class="button"
										aria-label={`Remove the grant of ${grant.principal.name}`}
										onclick={(event) => askRemove(event.currentTarget, grant)}
									>
										Remove
									</button>
								{/if}
							</div>
						</td>
					</tr>
					{#if (draft !== undefined && draft.length === 0) || failures[id]}
						<tr class="note">
							<td colspan={PERMISSIONS.length + 2}>
								{#if draft !== undefined && draft.length === 0}
									<p class="hint">A grant has a permission: remove it instead.</p>
								{/if}
								{#if failures[id]}<Problem error={failures[id]} />{/if}
							</td>
						</tr>
					{/if}
				{/each}
			</tbody>
		</table>
	</div>
{/if}

<form class="add" onsubmit={add}>
	<h3>Grant a principal</h3>
	{#if ungranted.length === 0}
		<p class="muted">Every principal has a grant here.</p>
	{:else}
		<div class="row">
			<div class="pick">
				<label for="principal" class="offscreen">Principal</label>
				<select id="principal" bind:value={chosen} required>
					<option value={null} disabled>Choose a principal</option>
					{#each ungranted as principal (principal.id)}
						<option value={principal.id}>
							{principal.name} ({principal.kind}{principal.disabled ? ', disabled' : ''})
						</option>
					{/each}
				</select>
			</div>
			<fieldset class="new">
				<legend class="offscreen">Permissions to grant</legend>
				{#each PERMISSIONS as permission (permission)}
					{@const by = givenBy(permission, adding)}
					<label
						class="check"
						title={by === null ? ALLOWS[permission] : `${by} includes ${permission}`}
					>
						<input
							type="checkbox"
							checked={given(adding).includes(permission)}
							disabled={by !== null}
							onchange={(event) =>
								(adding = toggle(adding, permission, event.currentTarget.checked))}
						/>
						{permission}
					</label>
				{/each}
			</fieldset>
			<button
				class="button primary"
				type="submit"
				disabled={chosen === null || adding.length === 0 || busy !== null}
			>
				Grant
			</button>
		</div>
		{#if addFailed}<Problem error={addFailed} />{/if}
	{/if}
</form>

<dl class="facts legend">
	{#each PERMISSIONS as permission (permission)}
		<dt>{permission}</dt>
		<dd>{ALLOWS[permission]}</dd>
	{/each}
</dl>
<p class="hint">
	A client learns of a change when it next asks for a registry token, within 5 minutes. Global
	admins may do everything in every namespace without a grant.
</p>

<style>
	.box {
		text-align: center;
		width: 4.5rem;
		padding-right: 0;
	}

	td.box {
		vertical-align: middle;
	}

	.who {
		overflow-wrap: anywhere;
	}

	.who a {
		margin-right: 0.3rem;
	}

	.changes {
		padding-left: 0.75rem;
	}

	.noted td {
		border-bottom: 0;
	}

	.note td {
		padding-top: 0;
	}

	.buttons {
		display: flex;
		gap: 0.5rem;
		justify-content: flex-end;
	}

	.add h3 {
		margin-top: 1.5rem;
	}

	.row {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		gap: 0.75rem 1.25rem;
	}

	.pick {
		flex: 1 1 16rem;
		max-width: 26rem;
	}

	.new {
		display: flex;
		flex-wrap: wrap;
		gap: 0 1rem;
	}

	.legend {
		margin-top: 1.5rem;
		font-size: 0.9rem;
	}
</style>
