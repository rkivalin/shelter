<script lang="ts">
	import { untrack } from 'svelte';
	import { api } from '#lib/api.js';
	import Dialog from '#lib/components/Dialog.svelte';
	import Field from '#lib/components/Field.svelte';
	import type { Done, Next } from '#lib/dialogs.svelte.js';
	import {
		chosenOf,
		endsAdmin,
		missing,
		namespacePicker,
		principalPicker,
		type Missing,
		type StoredGrant
	} from '#lib/grants.js';
	import { ALLOWS, boxesOf, fewest, toggle } from '#lib/permissions.js';
	import { named, namespaceNamed, type Phrase } from '#lib/phrase.js';
	import type { Grant, HeldGrant, Permission, Principal } from '#lib/types.js';

	type Scope = HeldGrant['namespace'];

	let {
		namespace,
		principal,
		permissions,
		viewer,
		onstored
	}: {
		/** The namespace of the grant, or those to choose one of. */
		namespace: Scope | Scope[];
		/** The principal of the grant, or those to choose one of. */
		principal: Pick<Principal, 'id' | 'name'> | Principal[];
		/** What the grant has that the dialog edits, where neither side is to choose. */
		permissions?: Permission[];
		/** Who sets the grant, and may lose the admin right by it. */
		viewer: Pick<Principal, 'id' | 'admin'>;
		/** Called with the grant once it is stored. Gives where this leads, if anywhere. */
		onstored: (grant: StoredGrant) => Next | undefined | Promise<Next | undefined>;
	} = $props();

	const id = $props.id();

	let picker = $derived(
		Array.isArray(principal)
			? principalPicker(principal)
			: Array.isArray(namespace)
				? namespacePicker(namespace)
				: null
	);

	let chosen = $state<number | null>(null);
	let granted = $state.raw<Permission[]>(untrack(() => permissions ?? ['pull']));
	let wrong = $state.raw<Missing>({ choice: null, permissions: null });

	let ends = $derived.by(() => {
		const who = chosenOf(principal, chosen);
		return (
			who !== null &&
			granted.length > 0 &&
			endsAdmin(viewer, { principal: who, permissions: granted })
		);
	});

	let title = $derived.by<Phrase>(() => {
		const where = Array.isArray(namespace) ? null : namespaceNamed(namespace.prefix);
		const who = Array.isArray(principal) ? null : named(principal.name);
		if (where !== null && who !== null) {
			return ['Edit the grant of ', who, ' in ', where];
		}
		return ['Add a grant', ...(who ? [' for ', who] : []), ...(where ? [' in ', where] : [])];
	});

	function choose(permission: Permission, on: boolean) {
		granted = toggle(granted, permission, on);
		wrong = { ...wrong, permissions: null };
	}

	async function submit(): Promise<Done | null> {
		wrong = missing(picker, chosen, granted);
		const where = chosenOf(namespace, chosen);
		const who = chosenOf(principal, chosen);
		if (where === null || who === null || wrong.permissions !== null) {
			return null;
		}
		const grant = await api<Grant>(fetch, `/api/v1/namespaces/${where.id}/grants/${who.id}`, {
			method: 'PUT',
			body: JSON.stringify({ permissions: fewest(granted) })
		});
		return {
			said: [
				picker === null ? 'Saved the grant of ' : 'Granted ',
				named(grant.principal.name),
				' in ',
				namespaceNamed(where.prefix)
			],
			...(await onstored({ ...grant, namespace: where }))
		};
	}
</script>

{#if picker?.options.length === 0}
	<Dialog {title} described>
		<p>{picker.none}</p>
	</Dialog>
{:else}
	<Dialog {title} action={picker === null ? 'Save grant' : 'Add grant'} {submit}>
		{#if picker !== null}
			<Field label={picker.label} wrong={wrong.choice === null ? null : [wrong.choice]}>
				{#snippet control(attributes)}
					<select
						{...attributes}
						name={picker.name}
						bind:value={chosen}
						onchange={() => (wrong = { ...wrong, choice: null })}
						aria-required="true"
					>
						<option value={null}>{picker.placeholder}</option>
						{#each picker.options as option (option.id)}
							<option value={option.id}>{option.text}</option>
						{/each}
					</select>
				{/snippet}
			</Field>
		{/if}
		<fieldset class="field" aria-describedby={ends ? `${id}-ends` : undefined}>
			<legend>Permissions</legend>
			{#each boxesOf(granted) as { permission, checked, by } (permission)}
				<label class="choice" class:fixed={by !== null}>
					<input
						type="checkbox"
						name="permission"
						value={permission}
						{checked}
						aria-disabled={by !== null ? 'true' : undefined}
						onclick={(event) => {
							if (by !== null) {
								event.preventDefault();
							}
						}}
						onchange={(event) => choose(permission, event.currentTarget.checked)}
						aria-invalid={wrong.permissions === null ? undefined : 'true'}
						aria-describedby={wrong.permissions === null ? undefined : `${id}-wrong`}
					/>
					<span>
						{permission}
						<span class="hint">
							{ALLOWS[permission]}
							{#if by !== null}Included in {by}.{/if}
						</span>
					</span>
				</label>
			{/each}
			{#if wrong.permissions !== null}
				<p class="error" role="alert" id={`${id}-wrong`}>{wrong.permissions}</p>
			{/if}
			<div role="status" id={`${id}-ends`}>
				{#if ends}
					<p class="notice">
						You will no longer be an admin of the namespace, and an admin of it has to give that
						back.
					</p>
				{/if}
			</div>
		</fieldset>
	</Dialog>
{/if}

<style>
	.fixed {
		cursor: default;
	}

	.fixed input {
		accent-color: var(--faint);
		cursor: default;
	}

	.notice {
		margin: 0.5rem 0 0;
	}

	.error {
		margin: 0.35rem 0 0;
		font-size: 0.93rem;
	}
</style>
