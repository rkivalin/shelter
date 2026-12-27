// How the UI writes what the registry has: sizes, times, digests, kinds of
// manifests and the commands that pull them.

const UNITS = ['B', 'kB', 'MB', 'GB', 'TB', 'PB'];

/**
 * A message of the API, which is written in lower case without a final
 * period, as a sentence of its own.
 */
export function sentence(message: string): string {
	const text = message.trim();
	if (text === '') {
		return text;
	}
	const end = /[.!?]$/.test(text) ? '' : '.';
	return `${text[0].toUpperCase()}${text.slice(1)}${end}`;
}

/** How many of a thing there are, as in `1 repository` or `5 repositories`. */
export function counted(count: number, one: string, many: string): string {
	return `${count} ${count === 1 ? one : many}`;
}

/** A number of bytes in SI units, as in `1.2 MB`, where 1 kB is 1000 bytes. */
export function formatSize(bytes: number, locale?: string): string {
	let value = bytes;
	let unit = 0;
	while (Math.abs(value) >= 999.5 && unit < UNITS.length - 1) {
		value /= 1000;
		unit += 1;
	}
	const digits = unit > 0 && Math.abs(value) < 9.95 ? 1 : 0;
	const number = value.toLocaleString(locale, { maximumFractionDigits: digits });
	return `${number} ${UNITS[unit]}`;
}

const MINUTE = 60;
const HOUR = 60 * MINUTE;
const DAY = 24 * HOUR;

/**
 * How long before `now` the time `at` was, as in `3 hours ago`, or the day
 * it was on when that is more than 30 days.
 */
export function formatAge(at: string, now: Date = new Date()): string {
	const seconds = (now.getTime() - new Date(at).getTime()) / 1000;
	const ago = (count: number, unit: string) => `${count} ${unit}${count === 1 ? '' : 's'} ago`;
	if (seconds < 45) {
		return 'just now';
	}
	if (seconds < HOUR) {
		return ago(Math.max(1, Math.round(seconds / MINUTE)), 'minute');
	}
	if (seconds < DAY) {
		return ago(Math.round(seconds / HOUR), 'hour');
	}
	if (seconds < 30 * DAY) {
		return ago(Math.round(seconds / DAY), 'day');
	}
	return at.slice(0, 10);
}

/**
 * When a token was last used, from its `last_used_at`. shelter writes the
 * first use in an hour only, and a while after it, so this says no more
 * than the hour.
 */
export function formatUse(at: string | null, now: Date = new Date()): string {
	if (at === null) {
		return 'never';
	}
	const seconds = (now.getTime() - new Date(at).getTime()) / 1000;
	const ago = (count: number, unit: string) => `${count} ${unit}${count === 1 ? '' : 's'} ago`;
	if (seconds < HOUR) {
		return 'in the last hour';
	}
	if (seconds < DAY) {
		return ago(Math.floor(seconds / HOUR), 'hour');
	}
	if (seconds < 30 * DAY) {
		return ago(Math.floor(seconds / DAY), 'day');
	}
	return at.slice(0, 10);
}

/** The day of the time `at`, in UTC, as in `2026-12-12`. */
export function formatDay(at: string): string {
	return new Date(at).toISOString().slice(0, 10);
}

/** The time `at` to the second, in UTC, as in `2026-12-12 21:40:07 UTC`. */
export function formatTime(at: string): string {
	return `${new Date(at).toISOString().slice(0, 19).replace('T', ' ')} UTC`;
}

/** Whether `text` is a digest. The name of a repository or a tag never is. */
export function isDigest(text: string): boolean {
	return /^[a-z0-9]+:[0-9a-f]+$/.test(text);
}

/** The algorithm of a digest with the first 12 digits of its hash. */
export function shortDigest(digest: string): string {
	const [algorithm, hash] = digest.split(':', 2);
	return hash === undefined ? digest : `${algorithm}:${hash.slice(0, 12)}`;
}

const INDEXES = [
	'application/vnd.oci.image.index.v1+json',
	'application/vnd.docker.distribution.manifest.list.v2+json'
];

/** Whether a manifest of `mediaType` lists other manifests. */
export function isIndex(mediaType: string): boolean {
	return INDEXES.includes(mediaType);
}

const IMAGE_CONFIGS = [
	'application/vnd.oci.image.config.v1+json',
	'application/vnd.docker.container.image.v1+json'
];

const HELM_CHART = 'application/vnd.cncf.helm.config.v1+json';

const ARTIFACT_KINDS: Record<string, string> = {
	[HELM_CHART]: 'Helm chart',
	'application/vnd.dev.cosign.artifact.sig.v1+json': 'signature',
	'application/vnd.dev.cosign.simplesigning.v1+json': 'signature',
	'application/vnd.cncf.notary.signature': 'signature',
	'application/vnd.dev.sigstore.bundle.v0.3+json': 'Sigstore bundle',
	'application/vnd.dev.sigstore.bundle+json;version=0.3': 'Sigstore bundle',
	'application/vnd.in-toto+json': 'attestation',
	'application/spdx+json': 'SBOM',
	'application/vnd.cyclonedx+json': 'SBOM',
	'application/vnd.syft+json': 'SBOM',
	'application/vnd.oci.empty.v1+json': 'artifact'
};

/** What kind of thing a manifest is: an image, an index, a chart, … */
export function kindOf(mediaType: string, artifactType: string | null): string {
	if (isIndex(mediaType)) {
		return 'index';
	}
	if (artifactType === null || IMAGE_CONFIGS.includes(artifactType)) {
		return 'image';
	}
	return ARTIFACT_KINDS[artifactType] ?? artifactType;
}

/** How a list names a count of referrers of an artifact type. */
export function referrerLabel(artifactType: string | null, count: number): string {
	const kind = artifactType === null ? 'referrer' : (ARTIFACT_KINDS[artifactType] ?? 'referrer');
	if (count === 1) {
		return kind;
	}
	return kind === 'SBOM' ? `${count} SBOMs` : `${count} ${kind}s`;
}

/** A platform as an index names it: `os/architecture` with a variant. */
export function platformName(platform: unknown): string | null {
	if (typeof platform !== 'object' || platform === null) {
		return null;
	}
	const { os, architecture, variant } = platform as Record<string, unknown>;
	if (typeof os !== 'string' || typeof architecture !== 'string') {
		return null;
	}
	const name = `${os}/${architecture}`;
	return typeof variant === 'string' && variant !== '' ? `${name}/${variant}` : name;
}

/** The format of a layer, as `tar+gzip`, or its whole media type. */
export function layerFormat(mediaType: string | null): string {
	if (mediaType === null) {
		return 'unknown';
	}
	const format = /^application\/vnd\.(?:oci\.image\.layer\.v1|docker\.image\.rootfs\.diff)\.(.+)$/;
	return format.exec(mediaType)?.[1] ?? mediaType;
}

/** Whether `platform` stands for no platform, as an attestation's does. */
export function isUnknownPlatform(platform: string): boolean {
	return platform === 'unknown/unknown';
}

/**
 * The commands that pull a manifest of repository `name` from the
 * registry at `registry`: by `tag` if it has one, and by `digest`. A Helm
 * chart is pulled with helm, an image or an index with docker, and any
 * other artifact with oras.
 */
export function pullCommands(
	registry: string,
	name: string,
	manifest: { mediaType: string; artifactType: string | null; digest: string },
	tag: string | null
): string[] {
	const repository = `${registry}/${name}`;
	const references = [...(tag === null ? [] : [`:${tag}`]), `@${manifest.digest}`];
	const kind = kindOf(manifest.mediaType, manifest.artifactType);
	if (manifest.artifactType === HELM_CHART) {
		const byTag = tag === null ? [] : [`helm pull oci://${repository} --version ${tag}`];
		return [...byTag, `helm pull oci://${repository}@${manifest.digest}`];
	}
	const client = kind === 'image' || kind === 'index' ? 'docker pull' : 'oras pull';
	return references.map((reference) => `${client} ${repository}${reference}`);
}
