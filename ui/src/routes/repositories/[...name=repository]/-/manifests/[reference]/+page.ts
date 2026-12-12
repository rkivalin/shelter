import { ApiError, api, read } from '#lib/api.js';
import { readDocument } from '#lib/document.js';
import { isIndex } from '#lib/format.js';
import type { Config, Manifest, Repository } from '#lib/types.js';
import type { PageLoad } from './$types';

const EMPTY = 'application/vnd.oci.empty.v1+json';

/** The largest config that shelter shows: 1 MiB. */
const MAX_CONFIG = 1024 * 1024;

export const load: PageLoad = async ({ fetch, params, url }) => {
	const base = `/api/v1/repositories/${params.name}`;
	const [repository, manifest] = await Promise.all([
		read<Repository>(fetch, base, url),
		read<Manifest>(fetch, `${base}/-/manifests/${params.reference}`, url)
	]);
	const tag = params.reference.includes(':') ? null : params.reference;
	const document = readDocument(manifest.manifest);
	const { config } = document;
	let configured: Promise<Config> | null = null;
	if (!isIndex(manifest.media_type) && config !== null && config.mediaType !== EMPTY) {
		if (!/[+/]json$/.test(config.mediaType ?? '')) {
			configured = Promise.resolve({ missing: 'the config isn’t JSON' });
		} else if ((config.size ?? 0) > MAX_CONFIG) {
			configured = Promise.resolve({ missing: 'the config is too large to show' });
		} else {
			const path = `${base}/-/manifests/${manifest.digest}/config`;
			configured = api<unknown>(fetch, path).then(
				(value) => ({ value }),
				(err: unknown) => ({ missing: err instanceof ApiError ? err.message : String(err) })
			);
		}
	}
	return { repository, manifest, tag, document, config: configured };
};
