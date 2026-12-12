import { read } from '#lib/api.js';
import type { Principals } from '#lib/types.js';
import type { PageLoad } from './$types';

export const load: PageLoad = async ({ fetch, url }) => {
	const list = await read<Principals>(fetch, '/api/v1/principals', url);
	return { list };
};
