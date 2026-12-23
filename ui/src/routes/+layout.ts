import { ApiError, VIEWER, api } from '#lib/api.js';
import { administersAny } from '#lib/sections.js';
import type { Namespaces, Principal, Session, Ui } from '#lib/types.js';
import type { LayoutLoad } from './$types';

// shelter serves one page for every path of the UI, and the app in it
// renders what the path asks for.
export const ssr = false;

export const load: LayoutLoad = async ({ fetch, depends }) => {
	depends(VIEWER);
	const [who, ui] = await Promise.all([
		viewerOf(fetch).then(async (viewer) => ({
			viewer,
			readsPrincipals: await readsPrincipals(fetch, viewer)
		})),
		api<Ui>(fetch, '/api/v1/ui')
	]);
	return { ...who, banner: ui.banner };
};

async function readsPrincipals(fetcher: typeof fetch, viewer: Principal | null): Promise<boolean> {
	if (viewer === null) {
		return false;
	}
	if (viewer.admin) {
		return true;
	}
	try {
		const { namespaces } = await api<Namespaces>(fetcher, '/api/v1/namespaces');
		return administersAny(namespaces);
	} catch {
		// The page then lacks a link, and shows all the same.
		return false;
	}
}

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
