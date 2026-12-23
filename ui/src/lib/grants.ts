// The grants of a namespace or of a principal, for the pages that list them
// and the dialog that adds and edits one.

import { given, lost } from './permissions.js';
import { named, type Phrase } from './phrase.js';
import type { Grant, HeldGrant, Namespace, Permission, Principal } from './types.js';

/** A grant as it is stored, with both of its sides. */
export type StoredGrant = Grant & HeldGrant;

/** What the dialog of a grant offers to choose from, for the side that isn't given. */
export interface Picker {
	/** The name of the select in its form. */
	name: string;
	label: string;
	/** What the select shows until something is chosen. */
	placeholder: string;
	options: { id: number; text: string }[];
	/** What the dialog says instead of the form when there is no option. */
	none: string;
}

/** The choice of the principal of a grant. */
export function principalPicker(principals: readonly Principal[]): Picker {
	return {
		name: 'principal',
		label: 'Principal',
		placeholder: 'Choose a principal',
		options: principals.map(({ id, name, kind, disabled }) => ({
			id,
			text: `${name} (${kind}${disabled ? ', disabled' : ''})`
		})),
		none: 'Every principal has a grant here already.'
	};
}

/** The choice of the namespace of a grant. */
export function namespacePicker(namespaces: readonly HeldGrant['namespace'][]): Picker {
	return {
		name: 'namespace',
		label: 'Namespace',
		placeholder: 'Choose a namespace',
		options: namespaces.map(({ id, prefix, visibility }) => ({
			id,
			text: `${prefix || '(root)'} (${visibility})`
		})),
		none: 'It has a grant already in every namespace that you administer.'
	};
}

/** The one of `side` with the id `chosen`, or `side` itself where it is given and not chosen. */
export function chosenOf<T extends { id: number }>(side: T | T[], chosen: number | null): T | null {
	return Array.isArray(side) ? (side.find(({ id }) => id === chosen) ?? null) : side;
}

/** What is wrong with each field of the dialog, or `null` for a field that isn't. */
export interface Missing {
	choice: string | null;
	permissions: string | null;
}

/**
 * What is missing for a grant of `permissions` to be stored, with `chosen`
 * from `picker`. The dialog has none when it edits a grant.
 */
export function missing(
	picker: Picker | null,
	chosen: number | null,
	permissions: readonly Permission[]
): Missing {
	const none =
		picker === null
			? 'A grant has at least one permission. To take them all away, remove the grant.'
			: 'Choose at least one permission.';
	return {
		choice: picker !== null && chosen === null ? `${picker.placeholder}.` : null,
		permissions: permissions.length === 0 ? none : null
	};
}

/** Those of `principals` that have none of `grants`, which are those of one namespace. */
export function withoutGrant(
	principals: readonly Principal[],
	grants: readonly Grant[]
): Principal[] {
	return principals.filter(({ id }) => !grants.some(({ principal }) => principal.id === id));
}

/** Those of `namespaces` that the viewer, whom the list is for, administers and may grant in. */
export function administered(namespaces: readonly Namespace[]): Namespace[] {
	return namespaces.filter(({ permissions }) => permissions.includes('admin'));
}

/** Those of `namespaces` where a principal has none of `grants`, which are all that the viewer sees of it. */
export function withoutGrantIn(
	namespaces: readonly Namespace[],
	grants: readonly HeldGrant[]
): Namespace[] {
	return namespaces.filter(({ id }) => !grants.some(({ namespace }) => namespace.id === id));
}

/**
 * `grants` with `grant` in place of the one that its principal had, or
 * among the others by name.
 */
export function withGrant(grants: readonly Grant[], grant: Grant): Grant[] {
	const others = grants.filter(({ principal }) => principal.id !== grant.principal.id);
	return [...others, grant].sort((a, b) => (a.principal.name < b.principal.name ? -1 : 1));
}

/** Whether `viewer`, who may set `grant`, administers its namespace no more once it is set. */
export function endsAdmin(
	viewer: Pick<Principal, 'id' | 'admin'>,
	grant: { principal: Pick<Principal, 'id'>; permissions: readonly Permission[] }
): boolean {
	return (
		!viewer.admin && grant.principal.id === viewer.id && !given(grant.permissions).includes('admin')
	);
}

/**
 * What follows when `viewer` removes `grant`, for the question that asks before
 * it. `admin` tells whether the principal of the grant is a global admin.
 */
export function afterRemoving(
	{ principal: { id, name }, namespace, permissions }: StoredGrant,
	admin: boolean,
	viewer: Pick<Principal, 'id' | 'admin'>
): Phrase {
	const verbs = lost(permissions, namespace.visibility);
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
