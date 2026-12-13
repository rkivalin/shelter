import { isHttpError } from '@sveltejs/kit';
import { eventsPath, gather, typeOf } from '#lib/activity.js';
import { read } from '#lib/api.js';
import type { RegistryEvents } from '#lib/types.js';
import type { PageLoad } from './$types';

export const load: PageLoad = async ({ fetch, url }) => {
	const filter = {
		type: typeOf(url.searchParams.get('type')),
		repository: (url.searchParams.get('repository') ?? '').trim()
	};
	try {
		const list = await gather(
			(after) => read<RegistryEvents>(fetch, eventsPath(filter, after), url),
			null
		);
		return { filter, list, problem: null };
	} catch (err) {
		// A repository name that can't be one, which the page says next to
		// where it was typed.
		if (isHttpError(err, 400)) {
			return { filter, list: { events: [], next: null }, problem: err.body.message };
		}
		throw err;
	}
};
