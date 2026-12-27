// What the JSON API answers with. Timestamps are RFC 3339 in UTC.

export type Visibility = 'private' | 'public';

/** A permission in a namespace, as a grant names it. */
export type Permission = 'pull' | 'push' | 'delete' | 'admin';

export interface Principal {
	id: number;
	name: string;
	kind: 'user' | 'robot';
	admin: boolean;
	disabled: boolean;
	managed: boolean;
	created_at: string;
}

export interface Principals {
	principals: Principal[];
}

export interface Session {
	principal: Principal | null;
}

/** What the configuration of shelter says the UI shows. */
export interface Ui {
	/** The text at the top of every page, if there is one. */
	banner: string | null;
}

export interface Namespace {
	id: number;
	prefix: string;
	visibility: Visibility;
	created_at: string;
	/** What the viewer may do there, with what each grant includes. */
	permissions: Permission[];
	/** How many repositories it has, without those of the namespaces inside it: null for a viewer that may not pull. */
	repositories: number | null;
	/**
	 * The namespace that takes its repositories when it is deleted: null for
	 * none. Only a global admin gets it.
	 */
	outer?: Pick<Namespace, 'id' | 'prefix'> | null;
}

export interface Namespaces {
	namespaces: Namespace[];
}

export interface Grant {
	principal: Pick<Principal, 'id' | 'name' | 'kind'>;
	/** The fewest permissions that give what the grant allows, such as `admin` alone. */
	permissions: Permission[];
}

export interface Grants {
	grants: Grant[];
}

/** A grant that a principal has, in a namespace. */
export interface HeldGrant {
	namespace: Pick<Namespace, 'id' | 'prefix' | 'visibility'>;
	/** The fewest permissions that give what the grant allows, such as `admin` alone. */
	permissions: Permission[];
}

/**
 * The grants of a principal: all of them for a global admin and the
 * principal itself, those in the namespaces it administers for an admin
 * of a namespace.
 */
export interface HeldGrants {
	grants: HeldGrant[];
}

/** A retention rule that keeps the tags it matches and that meet its conditions. */
export interface Keep {
	pattern: string;
	most_recent?: number;
	younger_than?: string;
}

/** The retention rules of a namespace: `{}` for a namespace that keeps everything. */
export interface Rules {
	keep?: Keep[];
	delete_untagged_after?: string;
}

/**
 * What is wrong with one field of what a request sent. `rule` counts the
 * retention rules from 1, for a field that is in one.
 */
export interface FieldError {
	rule?: number;
	field: string;
	message: string;
}

/** The tags that retention rules would delete: the first 1000, and how many there are. */
export interface DryRun {
	tags: { repository: string; tag: string; digest: string; pushed_at: string }[];
	total: number;
}

export interface Token {
	id: number;
	name: string;
	created_at: string;
	expires_at: string | null;
	last_used_at: string | null;
}

export interface Tokens {
	tokens: Token[];
}

/** A token that was just created, with the secret that it is, which no other answer has. */
export interface CreatedToken extends Token {
	token: string;
}

export interface Methods {
	oidc: boolean;
}

export interface ListedRepository {
	name: string;
	/** Plain text that says what it holds, or nothing. */
	description: string;
	namespace: string;
	/** The id of the namespace, for a viewer that may open its page: null for the others. */
	namespace_id: number | null;
	visibility: Visibility;
	last_push_at: string;
}

export interface Repositories {
	repositories: ListedRepository[];
	next: string | null;
}

export interface Repository {
	name: string;
	/** Plain text that says what it holds, or nothing. */
	description: string;
	registry: string;
	namespace: string;
	/** The id of the namespace, for a viewer that may open its page: null for the others. */
	namespace_id: number | null;
	visibility: Visibility;
	created_at: string;
	last_push_at: string;
	tags: number;
	permissions: string[];
}

export interface ReferrerCount {
	artifact_type: string | null;
	count: number;
}

export interface Tag {
	name: string;
	digest: string;
	pushed_at: string;
	media_type: string;
	artifact_type: string | null;
	blob_size: number;
	platforms: string[] | null;
	referrers: ReferrerCount[];
}

export interface Tags {
	tags: Tag[];
	next: string | null;
}

export interface Child {
	digest: string;
	media_type: string;
	blob_size: number;
}

export interface Referrer {
	digest: string;
	media_type: string;
	artifact_type: string | null;
	size: number;
	pushed_at: string;
	annotations: Record<string, string> | null;
}

export interface Manifest {
	digest: string;
	media_type: string;
	artifact_type: string | null;
	subject: string | null;
	size: number;
	pushed_at: string;
	blob_size: number;
	tags: string[];
	/** The manifest as it was pushed: JSON that nobody checked the shape of. */
	manifest: unknown;
	children: Child[];
	referrers: Referrer[];
	indexes: string[];
}

/** What a delete took out of a repository, with the manifest that it named among the manifests. */
export interface Deleted {
	tags: number;
	manifests: number;
}

/**
 * An entry of the history of the registry. `detail` names, by prefix and by
 * name, the namespace and the principal of an administrative change, and
 * says how it changed them. Their ids are those of the namespace and the
 * principal that have that prefix and that name now. The change of a
 * description is the only administrative one of a `repository`, and `detail`
 * has the new text.
 */
export interface RegistryEvent {
	id: number;
	at: string;
	/** Who made the change, or nobody for retention and clients without credentials. */
	actor: string | null;
	kind: string;
	repository: string | null;
	tag: string | null;
	digest: string | null;
	detail: Record<string, unknown>;
	namespace_id: number | null;
	principal_id: number | null;
}

/**
 * A page of the history. One can have fewer events than asked for and
 * still have `next`, which goes on further back.
 */
export interface RegistryEvents {
	events: RegistryEvent[];
	next: string | null;
}

/** The config of a manifest, or why the UI doesn't show it. */
export type Config = { value: unknown } | { missing: string };
