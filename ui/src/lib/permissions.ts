// The permissions of a grant and what each of them includes, as shelter
// has them: a grant holds the fewest permissions that give what it
// allows, such as `push` alone for `pull` and `push`, and a page shows
// everything that it allows.

import type { Permission, Visibility } from './types.js';

/** Every permission, in the order that shelter documents them in. */
export const PERMISSIONS: readonly Permission[] = ['pull', 'push', 'delete', 'admin'];

/** What a grant of each permission allows, for whoever grants it. */
export const ALLOWS: Record<Permission, string> = {
	pull: 'pull',
	push: 'pull and push, which creates repositories and tags',
	delete: 'delete manifests, tags and blobs',
	admin: 'everything, and edit the visibility, grants and retention rules of the namespace'
};

function includes(permission: Permission): readonly Permission[] {
	switch (permission) {
		case 'push':
			return ['pull'];
		case 'admin':
			return PERMISSIONS;
		default:
			return [];
	}
}

/** Whether `name` is the name of a permission. */
export function isPermission(name: string): name is Permission {
	return (PERMISSIONS as readonly string[]).includes(name);
}

/** The permissions that a grant of `granted` gives, each once, in the documented order. */
export function given(granted: readonly Permission[]): Permission[] {
	const held = new Set(granted.flatMap((each) => [each, ...includes(each)]));
	return PERMISSIONS.filter((each) => held.has(each));
}

/**
 * The fewest permissions that give what `granted` gives, in the
 * documented order, as a grant holds them.
 */
export function fewest(granted: readonly Permission[]): Permission[] {
	const all = given(granted);
	return all.filter((each) => givenBy(each, all) === null);
}

/**
 * The permission among `granted` that gives `permission` though it is
 * another one, as `push` gives `pull`, or `null` for none.
 */
export function givenBy(permission: Permission, granted: readonly Permission[]): Permission | null {
	return granted.find((each) => each !== permission && includes(each).includes(permission)) ?? null;
}

/**
 * The fewest permissions that give what `granted` gives with `permission`
 * added to it, or taken from it: the others that it gave stay.
 */
export function toggle(
	granted: readonly Permission[],
	permission: Permission,
	on: boolean
): Permission[] {
	const all = given(granted);
	return fewest(on ? [...all, permission] : all.filter((each) => each !== permission));
}

const VERBS: Record<Permission, string> = {
	pull: 'pull',
	push: 'push',
	delete: 'delete',
	admin: 'administer'
};

/**
 * What a principal may no longer do in a namespace of `visibility` once
 * its grant of `granted` is gone, as in `pull or push`, or `null` for
 * nothing: from a public namespace anyone may pull.
 */
export function lost(granted: readonly Permission[], visibility: Visibility): string | null {
	const verbs = given(granted)
		.filter((each) => each !== 'pull' || visibility === 'private')
		.map((each) => VERBS[each]);
	const last = verbs.pop();
	if (last === undefined) {
		return null;
	}
	return verbs.length === 0 ? last : `${verbs.join(', ')} or ${last}`;
}

/** Whether two grants give the same permissions. */
export function same(a: readonly Permission[], b: readonly Permission[]): boolean {
	const [all, other] = [given(a), given(b)];
	return PERMISSIONS.every((each) => all.includes(each) === other.includes(each));
}
