// What the header links to, and which of its links is the current one.

import type { Namespace, Principal } from './types.js';

/** A section of the UI, which the header links to by its name. */
export interface Section {
	name: string;
	href: string;
}

export const REPOSITORIES: Section = { name: 'Repositories', href: '/' };
export const NAMESPACES: Section = { name: 'Namespaces', href: '/namespaces' };
export const PRINCIPALS: Section = { name: 'Principals', href: '/principals' };
export const ACTIVITY: Section = { name: 'Activity', href: '/activity' };

/** The path of the page of the principal with `id`. */
export function principalPath(id: number): string {
	return `/principals/${id}`;
}

/** The path of the tab with the tokens of the principal with `id`. */
export function tokensPath(id: number): string {
	return `${principalPath(id)}/tokens`;
}

/** Whether the viewer that `namespaces` is the list for is an admin of any of them. */
export function administersAny(namespaces: readonly Pick<Namespace, 'permissions'>[]): boolean {
	return namespaces.some(({ permissions }) => permissions.includes('admin'));
}

/**
 * The sections that the header shows to `viewer`, in its order.
 * `readsPrincipals` tells whether it may list the principals, as a global
 * admin and an admin of a namespace may.
 */
export function sectionsFor(viewer: Principal | null, readsPrincipals: boolean): Section[] {
	if (viewer === null) {
		return [REPOSITORIES];
	}
	return [REPOSITORIES, NAMESPACES, ...(readsPrincipals ? [PRINCIPALS] : []), ACTIVITY];
}

/** The section that the page at `path` belongs to, or `null` for none. */
export function sectionOf(path: string): Section | null {
	if (path === '/' || within(path, '/repositories')) {
		return REPOSITORIES;
	}
	return [NAMESPACES, PRINCIPALS, ACTIVITY].find(({ href }) => within(path, href)) ?? null;
}

/**
 * The section that an error page at `path` leads back to: the one that the
 * page belongs to if it is among `shown`, those that the header shows to
 * the viewer, and the repositories otherwise.
 */
export function wayBack(path: string, shown: readonly Section[]): Section {
	return shown.find((section) => section === sectionOf(path)) ?? REPOSITORIES;
}

/**
 * The path that the current link of the header leads to while `viewer` is
 * at `path`, or `null` where no link is current. The viewer's own page is
 * under its name, or under its tokens, and not under the principals.
 */
export function currentLink(path: string, viewer: Principal | null): string | null {
	const own = viewer === null ? [] : [tokensPath(viewer.id), principalPath(viewer.id)];
	return own.find((href) => within(path, href)) ?? sectionOf(path)?.href ?? null;
}

function within(path: string, page: string): boolean {
	return path === page || path.startsWith(`${page}/`);
}
