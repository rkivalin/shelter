import { namespaceNamed, type Phrase } from './phrase.js';
import type { Namespace } from './types.js';

/** Those of `namespaces` with the text `search` in the name that the UI gives them, in upper or lower case. */
export function matching(namespaces: readonly Namespace[], search: string): Namespace[] {
	const text = search.trim().toLowerCase();
	return namespaces.filter(({ prefix }) => namespaceNamed(prefix).name.includes(text));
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
