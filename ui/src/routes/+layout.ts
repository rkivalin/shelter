import { ApiError, VIEWER, api } from '#lib/api.js';
import type { Principal, Session, Ui } from '#lib/types.js';
import type { LayoutLoad } from './$types';

// shelter serves one page for every path of the UI, and the app in it
// renders what the path asks for.
export const ssr = false;

export const load: LayoutLoad = async ({ fetch, depends }) => {
	depends(VIEWER);
	const [viewer, ui] = await Promise.all([viewerOf(fetch), api<Ui>(fetch, '/api/v1/ui')]);
	return { viewer, banner: ui.banner };
};

async function viewerOf(fetcher: typeof fetch): Promise<Principal | null> {
	try {
		const { principal } = await api<Session>(fetcher, '/auth/session');
		return principal;
	} catch (err) {
		// A session that is over, which the answer took the cookie of.
		if (err instanceof ApiError && err.status === 401) {
			return null;
		}
		throw err;
	}
}
