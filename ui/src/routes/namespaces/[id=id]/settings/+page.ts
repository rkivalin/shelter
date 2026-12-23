import { api, read } from '#lib/api.js';
import { isNeeded } from '#lib/namespaces.js';
import { repositoriesPath } from '#lib/repositories.js';
import type { Grants, Namespace, Repositories, Visibility } from '#lib/types.js';
import type { PageLoad } from './$types';

/** How many of its repositories the page names when a namespace can't be deleted. */
const NAMED = 10;

export const load: PageLoad = async ({ fetch, params, parent, url }) => {
	// The answer about the grants also says who may see this page.
	const [{ grants }, { namespace }] = await Promise.all([
		read<Grants>(fetch, `/api/v1/namespaces/${params.id}/grants`, url),
		parent()
	]);
	if (!isNeeded(namespace)) {
		const { outer, repositories } = namespace;
		const outerVisibility = outer && repositories ? await visibilityOf(fetch, outer.id) : null;
		return { grants: grants.length, needing: [], outerVisibility };
	}
	const { repositories } = await read<Repositories>(
		fetch,
		repositoriesPath({ namespace: namespace.id, limit: NAMED }),
		url
	);
	return {
		grants: grants.length,
		needing: repositories.map(({ name }) => name),
		outerVisibility: null
	};
};

/** The visibility of the namespace with `id`, or `null` where it can't be read: the page shows without it. */
async function visibilityOf(fetcher: typeof fetch, id: number): Promise<Visibility | null> {
	try {
		return (await api<Namespace>(fetcher, `/api/v1/namespaces/${id}`)).visibility;
	} catch {
		return null;
	}
}
