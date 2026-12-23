import { read } from '#lib/api.js';
import type { Grants } from '#lib/types.js';
import type { PageLoad } from './$types';

export const load: PageLoad = async ({ fetch, params, url }) => {
	// The API tells who may read this page as it does for the grants.
	await read<Grants>(fetch, `/api/v1/namespaces/${params.id}/grants`, url);
};
