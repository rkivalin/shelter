import { redirect } from '@sveltejs/kit';
import { activityPath, eventsPath, filterOf, findsNothing, gather } from '#lib/activity.js';
import { read } from '#lib/api.js';
import type { RegistryEvents } from '#lib/types.js';
import type { PageLoad } from './$types';

export const load: PageLoad = async ({ fetch, url }) => {
	const filter = filterOf(url.searchParams);
	if (url.searchParams.has('repository')) {
		redirect(307, activityPath(filter));
	}
	if (findsNothing(filter)) {
		return { filter, list: { events: [], next: null } satisfies RegistryEvents };
	}
	const list = await gather(
		(after) => read<RegistryEvents>(fetch, eventsPath(filter, after), url),
		null
	);
	return { filter, list };
};
