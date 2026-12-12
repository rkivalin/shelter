import { read } from '#lib/api.js';
import type { Namespaces } from '#lib/types.js';
import type { PageLoad } from './$types';

export const load: PageLoad = async ({ fetch, url }) => {
	const list = await read<Namespaces>(fetch, '/api/v1/namespaces', url);
	return { list };
};
