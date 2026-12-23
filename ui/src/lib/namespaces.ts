import { namespaceNamed, type Phrase } from './phrase.js';
import type { Namespace } from './types.js';

/** A part of a page with an address of its own, for `Tabs.svelte`. */
export interface Tab {
	name: string;
	href: string;
}

/**
 * The tabs of the page of `namespace`, the one that it opens with first. Only
 * an admin of the namespace gets any: anyone else sees its repositories alone.
 */
export function tabsOf({ id, permissions }: Pick<Namespace, 'id' | 'permissions'>): Tab[] {
	if (!permissions.includes('admin')) {
		return [];
	}
	const base = `/namespaces/${id}`;
	return [
		{ name: 'Repositories', href: base },
		{ name: 'Access', href: `${base}/access` },
		{ name: 'Retention', href: `${base}/retention` },
		{ name: 'Settings', href: `${base}/settings` }
	];
}

/** Those of `namespaces` with the text `search` in the name that the UI gives them, in upper or lower case. */
export function matching(namespaces: readonly Namespace[], search: string): Namespace[] {
	const text = search.trim().toLowerCase();
	return namespaces.filter(({ prefix }) => namespaceNamed(prefix).name.includes(text));
}

/** Which repositories the namespace with `prefix` has, for its page. */
export function takesNow(prefix: string): Phrase {
	if (prefix === '') {
		return ['The repositories that no other namespace takes.'];
	}
	const where = namespaceNamed(prefix);
	return prefix.endsWith('/')
		? ['The repositories whose names begin with ', where, ', unless a longer prefix takes them.']
		: ['The repository ', where, ' alone.'];
}

/** The name of a repository that the namespace with `prefix` takes, for the command of a first push. */
export function exampleIn(prefix: string): string {
	return prefix === '' || prefix.endsWith('/') ? `${prefix}app` : prefix;
}

/** What a namespace with `prefix` takes, for whoever is choosing the prefix. */
export function takes(prefix: string): Phrase {
	if (prefix === '') {
		return ['Empty: the root namespace, which takes every name that no other namespace does.'];
	}
	const where = namespaceNamed(prefix);
	return prefix.endsWith('/')
		? ['Takes the repositories whose names begin with ', where, '.']
		: [
				'Takes the repository ',
				where,
				' alone. End it with a slash to take the repositories under it.'
			];
}
