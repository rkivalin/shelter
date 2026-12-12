// The permissions of a grant and what each of them includes, as shelter
// has them: a grant holds what was granted, and `push` alone lets its
// principal pull as well.

import type { Permission } from './types.js';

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

/** The permissions that a grant of `granted` gives, each once, in the documented order. */
export function given(granted: readonly Permission[]): Permission[] {
	const held = new Set(granted.flatMap((each) => [each, ...includes(each)]));
	return PERMISSIONS.filter((each) => held.has(each));
}

/**
 * The permission among `granted` that gives `permission` though it is
 * another one, as `push` gives `pull`, or `null` for none.
 */
export function givenBy(permission: Permission, granted: readonly Permission[]): Permission | null {
	return granted.find((each) => each !== permission && includes(each).includes(permission)) ?? null;
}

/** `granted` with `permission` added to it or taken from it, in the documented order. */
export function toggle(
	granted: readonly Permission[],
	permission: Permission,
	on: boolean
): Permission[] {
	return PERMISSIONS.filter((each) => (each === permission ? on : granted.includes(each)));
}

/** Whether two grants hold the same permissions. */
export function same(a: readonly Permission[], b: readonly Permission[]): boolean {
	return PERMISSIONS.every((each) => a.includes(each) === b.includes(each));
}
