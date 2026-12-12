// What the UI reads of a manifest and of the config of an image. Both are
// JSON that their pusher wrote, so nothing in them is taken for granted:
// what doesn't have the shape it should is left out.

/** A descriptor of a blob or of a manifest. */
export interface Descriptor {
	mediaType: string | null;
	digest: string;
	size: number | null;
	artifactType: string | null;
	platform: unknown;
	annotations: Record<string, string>;
}

/** What a manifest says. */
export interface Document {
	config: Descriptor | null;
	layers: Descriptor[];
	manifests: Descriptor[];
	annotations: Record<string, string>;
}

/** What the config of an image says. */
export interface ImageConfig {
	created: string | null;
	author: string | null;
	platform: unknown;
	user: string | null;
	workingDir: string | null;
	entrypoint: string[];
	cmd: string[];
	env: string[];
	exposedPorts: string[];
	labels: Record<string, string>;
	history: Step[];
}

/** A step of the history of an image. */
export interface Step {
	created: string | null;
	createdBy: string | null;
	comment: string | null;
	emptyLayer: boolean;
}

function object(value: unknown): Record<string, unknown> | null {
	return typeof value === 'object' && value !== null && !Array.isArray(value)
		? (value as Record<string, unknown>)
		: null;
}

function text(value: unknown): string | null {
	return typeof value === 'string' ? value : null;
}

function texts(value: unknown): string[] {
	return Array.isArray(value) ? value.filter((each) => typeof each === 'string') : [];
}

/** The members of `value` whose values are strings, in their order. */
export function strings(value: unknown): Record<string, string> {
	const entries = Object.entries(object(value) ?? {});
	return Object.fromEntries(
		entries.filter((entry): entry is [string, string] => typeof entry[1] === 'string')
	);
}

function descriptor(value: unknown): Descriptor | null {
	const fields = object(value);
	const digest = text(fields?.digest);
	if (fields === null || digest === null) {
		return null;
	}
	return {
		mediaType: text(fields.mediaType),
		digest,
		size: typeof fields.size === 'number' ? fields.size : null,
		artifactType: text(fields.artifactType),
		platform: fields.platform,
		annotations: strings(fields.annotations)
	};
}

function descriptors(value: unknown): Descriptor[] {
	const listed = Array.isArray(value) ? value.map(descriptor) : [];
	return listed.filter((each) => each !== null);
}

/** Reads a manifest. */
export function readDocument(value: unknown): Document {
	const fields = object(value) ?? {};
	return {
		config: descriptor(fields.config),
		layers: descriptors(fields.layers),
		manifests: descriptors(fields.manifests),
		annotations: strings(fields.annotations)
	};
}

/**
 * The digest of the image that `descriptor` in an index attests to, if it
 * is the manifest of an attestation that BuildKit put there.
 */
export function attestationOf(descriptor: Descriptor): string | null {
	const { annotations } = descriptor;
	if (annotations['vnd.docker.reference.type'] !== 'attestation-manifest') {
		return null;
	}
	return annotations['vnd.docker.reference.digest'] ?? '';
}

/** What the config of a Helm chart says. */
export interface ChartConfig {
	name: string | null;
	version: string | null;
	appVersion: string | null;
	description: string | null;
	type: string | null;
	home: string | null;
	keywords: string[];
}

/** Reads the config of a Helm chart. */
export function readChartConfig(value: unknown): ChartConfig {
	const fields = object(value) ?? {};
	return {
		name: text(fields.name),
		version: text(fields.version),
		appVersion: text(fields.appVersion),
		description: text(fields.description),
		type: text(fields.type),
		home: text(fields.home),
		keywords: texts(fields.keywords)
	};
}

/** Reads the config of an image. */
export function readImageConfig(value: unknown): ImageConfig {
	const fields = object(value) ?? {};
	const config = object(fields.config) ?? {};
	const history = Array.isArray(fields.history) ? fields.history : [];
	return {
		created: text(fields.created),
		author: text(fields.author),
		platform: fields,
		user: text(config.User),
		workingDir: text(config.WorkingDir),
		entrypoint: texts(config.Entrypoint),
		cmd: texts(config.Cmd),
		env: texts(config.Env),
		exposedPorts: Object.keys(object(config.ExposedPorts) ?? {}),
		labels: strings(config.Labels),
		history: history.map((step) => {
			const each = object(step) ?? {};
			return {
				created: text(each.created),
				createdBy: text(each.created_by),
				comment: text(each.comment),
				emptyLayer: each.empty_layer === true
			};
		})
	};
}
