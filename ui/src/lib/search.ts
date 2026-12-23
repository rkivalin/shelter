// How a search follows what is typed while the browser is on the way to
// another address of the same page: neither may undo the other.

import { addressWith } from './address.js';

type Address = Pick<URL, 'pathname' | 'search'>;

/**
 * The address that searches for `text` on the page at `at`. While the browser
 * is on the way to another address of that page, `to`, as after a link to
 * another type of a list, the search goes on from there.
 */
export function searchPath(at: Address, to: Address | undefined, text: string): string {
	const from = to?.pathname === at.pathname ? to : at;
	return addressWith(from, 'search', text.trim());
}

/** The search at an address with the parameters `query`. */
export function searchOf(query: Pick<URLSearchParams, 'get'>): string {
	return (query.get('search') ?? '').trim();
}

/** A navigation, of which `goto` is the type of one that the page itself makes. */
interface Way {
	type: string;
	from: { url: Address } | null;
	to: { url: Address } | null;
}

/**
 * Whether what is typed and not yet searched for still follows when `way`
 * begins: a control of the list, such as a choice of what it shows, sets its
 * own part of the address only, and a link that was followed goes on.
 */
export function follows({ type, from, to }: Way): boolean {
	return type === 'goto' && from?.url.pathname === to?.url.pathname;
}

/**
 * The text in the field after a navigation of `type` to an address with the
 * search `value`, when `typed` is in it. More may be typed since the
 * navigation began, and is `pending` then until it is searched for.
 */
export function textAfter(type: string, value: string, typed: string, pending: boolean): string {
	return type === 'goto' || pending ? typed : value;
}
