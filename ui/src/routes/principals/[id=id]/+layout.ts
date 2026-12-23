import { read } from '#lib/api.js';
import type { Principal } from '#lib/types.js';
import type { LayoutLoad } from './$types';

export const load: LayoutLoad = async ({ fetch, params, route, url }) => {
	// What reads the route runs again for every tab, and the principal is as it is now.
	void route.id;
	return { principal: await read<Principal>(fetch, `/api/v1/principals/${params.id}`, url) };
};
