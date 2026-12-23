import { read } from '#lib/api.js';
import { repositoriesPath } from '#lib/repositories.js';
import { searchOf } from '#lib/search.js';
import type { Grants, Repositories } from '#lib/types.js';
import type { PageLoad } from './$types';

export const load: PageLoad = async ({ fetch, parent, url }) => {
	const search = searchOf(url.searchParams);
	const { namespace } = await parent();
	const list = await read<Repositories>(
		fetch,
		repositoriesPath({ search, namespace: namespace.id }),
		url
	);
	if (namespace.repositories !== 0 || !namespace.permissions.includes('admin')) {
		return { search, list, ungranted: false };
	}
	const { grants } = await read<Grants>(fetch, `/api/v1/namespaces/${namespace.id}/grants`, url);
	return { search, list, ungranted: grants.length === 0 };
};
