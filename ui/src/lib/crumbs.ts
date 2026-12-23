import { namespaceNamed, type Name } from './phrase.js';
import { REPOSITORIES } from './sections.js';
import type { Repository } from './types.js';

/** A page that another one is under, for `Crumbs.svelte`. */
export interface Crumb extends Name {
	/** The path of the page, or `null` for a viewer who may not open it. */
	href: string | null;
}

/** The pages that the page of `repository` is under. */
export function crumbsOf(repository: Pick<Repository, 'namespace' | 'namespace_id'>): Crumb[] {
	const { namespace, namespace_id: id } = repository;
	return [
		REPOSITORIES,
		{ ...namespaceNamed(namespace), href: id === null ? null : `/namespaces/${id}` }
	];
}
