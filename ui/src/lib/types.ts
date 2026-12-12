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

export interface Namespace {
	id: number;
	prefix: string;
	visibility: Visibility;
	created_at: string;
	/** What the viewer may do there, with what each grant includes. */
	permissions: Permission[];
}

export interface Namespaces {
	namespaces: Namespace[];
}

export interface Grant {
	principal: Pick<Principal, 'id' | 'name' | 'kind'>;
	/** The permissions as they were granted, without what they include. */
	permissions: Permission[];
}

export interface Grants {
	grants: Grant[];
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
	namespace: string;
	visibility: Visibility;
	last_push_at: string;
}

export interface Repositories {
	repositories: ListedRepository[];
	next: string | null;
}

export interface Repository {
	name: string;
	registry: string;
	namespace: string;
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

/** The config of a manifest, or why the UI doesn't show it. */
export type Config = { value: unknown } | { missing: string };
