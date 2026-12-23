import { read } from '#lib/api.js';
import type { Namespace } from '#lib/types.js';
import type { LayoutLoad } from './$types';

export const load: LayoutLoad = async ({ fetch, params, route, url }) => {
	// What reads the route runs again for every tab, and the numbers are those of now.
	void route.id;
	return { namespace: await read<Namespace>(fetch, `/api/v1/namespaces/${params.id}`, url) };
};
