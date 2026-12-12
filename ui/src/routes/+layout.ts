import { ApiError, VIEWER, api } from '#lib/api.js';
import type { Session } from '#lib/types.js';
import type { LayoutLoad } from './$types';

// shelter serves one page for every path of the UI, and the app in it
// renders what the path asks for.
export const ssr = false;

export const load: LayoutLoad = async ({ fetch, depends }) => {
	depends(VIEWER);
	try {
		const { principal } = await api<Session>(fetch, '/auth/session');
		return { viewer: principal };
	} catch (err) {
		// A session that is over, which the answer took the cookie of.
		if (err instanceof ApiError && err.status === 401) {
			return { viewer: null };
		}
		throw err;
	}
};
