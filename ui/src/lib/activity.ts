// How the activity page tells the history of the registry: a sentence for
// each event, with links to what it names, and the deletions of a
// retention pass, or those of one delete of a manifest or a repository,
// folded into one entry.

import { formatDay, isDigest, shortDigest } from './format.js';
import { wentWith } from './manifests.js';
import { given, isPermission } from './permissions.js';
import type { RegistryEvent, RegistryEvents } from './types.js';

/**
 * A piece of the sentence that tells what an event did: words, a `name`
 * (of a repository, a tag, a namespace, a principal or a token), which
 * links to its page where there is one, or a `digest`, which links to the
 * page of its manifest while the registry can be expected to have it.
 */
export interface Part {
	text: string;
	kind?: 'name' | 'digest';
	href?: string;
}

/** The types of events that the API lists on their own, as `type` names them. */
export const TYPES = [
	{ value: '', label: 'Everything' },
	{ value: 'pushes', label: 'Pushes' },
	{ value: 'deletions', label: 'Deletions' },
	{ value: 'retention', label: 'Retention' },
	{ value: 'changes', label: 'Changes' }
] as const;

export type Type = (typeof TYPES)[number]['value'];

/** The type that `value`, a parameter of the page, names: everything for any other. */
export function typeOf(value: string | null): Type {
	return TYPES.find((type) => type.value === value)?.value ?? '';
}

/** What the activity page shows: the events of one type or all of them. */
export interface Filter {
	type: Type;
	/** A part of the names of the repositories that the events are of, or nothing for every event. */
	search: string;
}

/**
 * What the activity page shows at an address with the parameters `query`.
 * `repository`, the whole name of one, is a search for that name.
 */
export function filterOf(query: URLSearchParams): Filter {
	const search = query.get('search') || query.get('repository') || '';
	return { type: typeOf(query.get('type')), search: search.trim() };
}

/** The nouns for an event of each type. */
const NOUNS: Record<Type, string> = {
	'': 'event',
	pushes: 'push',
	deletions: 'deletion',
	retention: 'deletion by retention',
	changes: 'change'
};

/**
 * What the page says when it has no event for `filter`. `further` tells
 * whether the history goes on where the page stopped looking.
 */
export function nothingFound({ type, search }: Filter, further: boolean): string {
	if (search !== '') {
		const which = further ? 'recent ' : '';
		const none = `No ${which}${NOUNS[type]} that you may see concerns a repository with “${search}” in its name.`;
		return type === 'changes'
			? `${none} Of the changes, only those of descriptions concern one.`
			: none;
	}
	return further
		? 'None of the most recent events concern what you may see.'
		: 'Nothing of this kind has happened that you may see.';
}

function query(filter: Filter, after: string | null = null): string {
	const query = new URLSearchParams();
	if (filter.type !== '') {
		query.set('type', filter.type);
	}
	const text = filter.search.trim();
	if (text !== '') {
		query.set('search', text);
	}
	if (after !== null) {
		query.set('after', after);
	}
	const search = query.toString();
	return search === '' ? '' : `?${search}`;
}

/** The path of the page that shows the events of `filter`. */
export function activityPath(filter: Filter): string {
	return `/activity${query(filter)}`;
}

/** The path in the API of the page of the events of `filter` after `after`. */
export function eventsPath(filter: Filter, after: string | null): string {
	return `/api/v1/events${query(filter, after)}`;
}

/**
 * How many entries a page of the activity page has at least, when the
 * history has them: events, or those that show as one, as {@link fold} makes
 * them.
 */
export const SHOWN = 50;

/** The most pages of the API that one page of the activity page reads. */
export const ROUNDS = 10;

/**
 * Reads pages of the events with `read`, from the one after `after`, until
 * they make {@link SHOWN} entries or the history ends. A page of the API
 * looks through a part of the history only, and has few events or none
 * when the viewer may see few of them, and a pass of retention can fill
 * many pages: this reads at most {@link ROUNDS} pages, and `next` says
 * where to go on from.
 *
 * It reads on while a page ends with an event of a delete of a manifest,
 * which may go on in the next page, so that an entry counts all that the
 * delete took, unless the last of the {@link ROUNDS} pages ends inside one.
 * The delete of a repository may have far more events, and has the counts in
 * one of its own.
 */
export async function gather(
	read: (after: string | null) => Promise<RegistryEvents>,
	after: string | null
): Promise<RegistryEvents> {
	const events: RegistryEvent[] = [];
	let next = after;
	for (let round = 0; round < ROUNDS; round++) {
		const page = await read(next);
		events.push(...page.events);
		next = page.next;
		const last = page.events.at(-1);
		const cut = last !== undefined && deletionsIn(events).has(last);
		if (next === null || (fold(events).length >= SHOWN && !cut)) {
			break;
		}
	}
	return { events, next };
}

function text(value: unknown): string {
	return typeof value === 'string' ? value : '';
}

function number(value: unknown): number {
	return typeof value === 'number' ? value : 0;
}

/** Whether retention made the change, rather than a principal or a client. */
export function byRetention(event: RegistryEvent): boolean {
	return event.actor === null && event.detail.by === 'retention';
}

/** Who made the change, as the subject of its sentence. */
export function actorOf(event: RegistryEvent): string {
	if (event.actor !== null) {
		return event.actor;
	}
	return byRetention(event) ? 'Retention' : 'A client without credentials';
}

function name(value: string, href?: string): Part {
	return { text: value, kind: 'name', href };
}

function digest(value: string, href?: string): Part {
	return { text: value, kind: 'digest', href };
}

/** Whether `event` tells that a delete of a repository reached its end. */
function endsRemoval({ kind }: RegistryEvent): boolean {
	return kind === 'repository.delete';
}

/** Whether `event` is of a tag or a manifest that a delete of its repository took. */
export function wentWithRepository({ kind, detail }: RegistryEvent): boolean {
	return (kind === 'tag.delete' || kind === 'manifest.delete') && detail.with === 'repository';
}

function repositoryHref(repository: string): string {
	return `/repositories/${repository}`;
}

function prefixName(prefix: string): string {
	return prefix === '' ? '(root)' : prefix;
}

function namespace(event: RegistryEvent): Part {
	const href = event.namespace_id === null ? undefined : `/namespaces/${event.namespace_id}`;
	return name(prefixName(text(event.detail.namespace)), href);
}

/**
 * The principal named `principal` in `event`. It links to the page of the
 * principal that has that name now, which is the one the event's
 * `principal_id` stands for.
 */
function principal(event: RegistryEvent, principal: string): Part {
	const current = text(event.detail.name) || text(event.detail.principal);
	const linked = event.principal_id !== null && principal === current;
	return name(principal, linked ? `/principals/${event.principal_id}` : undefined);
}

function list(words: string[]): string {
	if (words.length < 2) {
		return words.join('');
	}
	return `${words.slice(0, -1).join(', ')} and ${words[words.length - 1]}`;
}

function counted(count: number, one: string, many = `${one}s`): string {
	return `${count} ${count === 1 ? one : many}`;
}

/** Why `event`, a deletion, deleted what it did, for the end of its sentence, or nothing. */
function reasonOf(event: RegistryEvent): Part[] {
	const { kind, detail } = event;
	const along = text(detail.with);
	if (byRetention(event)) {
		return [{ text: ' by the rules of ' }, name(prefixName(text(detail.namespace)))];
	}
	if (wentWithRepository(event)) {
		return [{ text: ' along with its repository' }];
	}
	if (kind === 'manifest.delete' && isDigest(along)) {
		return [{ text: ' along with the manifest ' }, digest(along)];
	}
	return [];
}

/**
 * What `event` did, as the rest of a sentence that {@link actorOf} begins.
 * Unless it is `alone`, it is in an entry that says why it was deleted: by
 * the rules of a namespace, or along with another manifest or its repository.
 */
export function describe(event: RegistryEvent, alone = true): Part[] {
	const { detail } = event;
	const repository = event.repository ?? '';
	const manifest = event.digest ?? '';
	const home = wentWithRepository(event) ? undefined : repositoryHref(repository);
	const why = alone ? reasonOf(event) : [];
	switch (event.kind) {
		case 'tag.push': {
			const href = `${repositoryHref(repository)}/-/manifests/${manifest}`;
			return [
				{ text: 'pushed ' },
				name(`${repository}:${event.tag ?? ''}`, href),
				{ text: ' ' },
				digest(manifest, href)
			];
		}
		case 'tag.delete':
			return [
				{ text: 'deleted the tag ' },
				name(`${repository}:${event.tag ?? ''}`, home),
				{ text: ' ' },
				digest(manifest),
				...why
			];
		case 'manifest.delete':
			return [
				{ text: 'deleted the manifest ' },
				digest(manifest),
				{ text: ' from ' },
				name(repository, home),
				...why
			];
		case 'repository.delete':
			return [
				{ text: 'deleted the repository ' },
				name(repository),
				{ text: wentWith(number(detail.tags), number(detail.manifests), 'manifest') }
			];
		case 'repository.update':
			return [
				{ text: `${descriptionOf(event) === null ? 'removed' : 'changed'} the description of ` },
				name(repository, repositoryHref(repository))
			];
		case 'blob.delete':
			return [
				{ text: 'deleted the blob ' },
				digest(manifest),
				{ text: ' from ' },
				name(repository, repositoryHref(repository))
			];
		case 'namespace.create':
			return [{ text: `created the ${text(detail.visibility)} namespace ` }, namespace(event)];
		case 'namespace.update':
			return [
				{ text: 'made the namespace ' },
				namespace(event),
				{ text: ` ${text(detail.visibility)}` }
			];
		case 'namespace.delete':
			return [{ text: 'deleted the namespace ' }, namespace(event)];
		case 'grant.set': {
			const named = Array.isArray(detail.permissions) ? detail.permissions.map(text) : [];
			const permissions = given(named.filter(isPermission));
			return [
				{ text: 'granted ' },
				principal(event, text(detail.principal)),
				{ text: ` ${list(permissions)} in ` },
				namespace(event)
			];
		}
		case 'grant.delete':
			return [
				{ text: 'removed the grant of ' },
				principal(event, text(detail.principal)),
				{ text: ' in ' },
				namespace(event)
			];
		case 'retention.set': {
			const set = typeof detail.rules === 'object' && detail.rules !== null;
			const empty = !set || Object.keys(detail.rules as object).length === 0;
			return [
				{ text: empty ? 'removed the retention rules of ' : 'set the retention rules of ' },
				namespace(event)
			];
		}
		case 'principal.create':
			return created(event);
		case 'principal.update':
			return updated(event);
		case 'principal.delete':
			return [
				{ text: `deleted the ${text(detail.kind) || 'principal'} ` },
				principal(event, text(detail.principal))
			];
		case 'token.create': {
			const expires = text(detail.expires_at);
			return [
				{ text: 'created the token ' },
				name(text(detail.token)),
				{ text: ' of ' },
				principal(event, text(detail.principal)),
				{
					text:
						expires === '' ? ', which never expires' : `, which expires on ${formatDay(expires)}`
				}
			];
		}
		case 'token.delete':
			return [
				{ text: 'deleted the token ' },
				name(text(detail.token)),
				{ text: ' of ' },
				principal(event, text(detail.principal))
			];
		default:
			return [{ text: 'recorded ' }, name(event.kind)];
	}
}

function created(event: RegistryEvent): Part[] {
	const { detail } = event;
	const who = text(detail.principal);
	const admin = detail.admin === true;
	if (detail.kind === 'user' && event.actor === who) {
		return [
			{
				text: admin
					? 'signed in for the first time, as a global admin'
					: 'signed in for the first time'
			}
		];
	}
	return [
		{ text: `created the ${text(detail.kind) || 'principal'} ` },
		principal(event, who),
		...(admin ? [{ text: ' as a global admin' }] : [])
	];
}

function updated(event: RegistryEvent): Part[] {
	const { detail } = event;
	const before = text(detail.principal);
	const now = text(detail.name) || before;
	const clauses: Part[][] = [];
	if (typeof detail.name === 'string') {
		clauses.push([
			{ text: 'renamed ' },
			principal(event, before),
			{ text: ' to ' },
			principal(event, now)
		]);
	}
	if (typeof detail.admin === 'boolean') {
		clauses.push([
			{ text: 'made ' },
			principal(event, now),
			{ text: detail.admin ? ' a global admin' : ' no longer a global admin' }
		]);
	}
	if (typeof detail.disabled === 'boolean') {
		clauses.push([{ text: detail.disabled ? 'disabled ' : 'enabled ' }, principal(event, now)]);
	}
	if (clauses.length === 0) {
		return [{ text: 'changed ' }, principal(event, now)];
	}
	return clauses.flatMap((clause, n) => (n === 0 ? clause : [{ text: ' and ' }, ...clause]));
}

/**
 * Deletions that retention made one after another by the rules of one
 * namespace, the most recent first: one pass, or the ones of the page
 * that were not interrupted by anything else.
 */
export interface Run {
	namespace: string;
	events: RegistryEvent[];
}

/**
 * What one delete of a manifest by its digest deleted, the most recent
 * first: the manifest, its tags and the manifests that went along.
 */
export interface Deletion {
	/** The digest that the delete named. */
	digest: string;
	events: RegistryEvent[];
}

/**
 * The events that the page has of a delete of a repository, the most recent
 * first: the one that tells that it reached its end, unless it is running or
 * failed, and those of the tags and the manifests that it took.
 */
export interface Removal {
	events: RegistryEvent[];
}

/**
 * An entry of the activity page: an event, a run of retention deletions, the
 * events of one delete of a manifest, or those of the delete of a repository.
 */
export type Entry =
	{ event: RegistryEvent } | { run: Run } | { deletion: Deletion } | { removal: Removal };

/**
 * The longest time between two events of the delete of one repository. It
 * deletes in batches that follow each other within seconds.
 */
export const REMOVAL_GAP_MS = 60 * 1000;

/**
 * The longest time between two deletions of retention in one run. A pass
 * runs every hour and deletes in batches that follow each other closely.
 */
export const RUN_GAP_MS = 15 * 60 * 1000;

/**
 * `events`, the most recent first, as the entries of the page: deletions
 * of retention that follow each other by the rules of the same namespace
 * are folded into a run, the events of one delete of a manifest into a
 * deletion, and those of a delete of a repository into a removal, when there
 * are at least two of them.
 */
export function fold(events: RegistryEvent[]): Entry[] {
	const entries: Entry[] = [];
	const deletions = deletionsIn(events);
	const removals = removalsIn(events);
	let run: Run | null = null;
	const close = () => {
		if (run !== null) {
			entries.push(run.events.length > 1 ? { run } : { event: run.events[0] });
			run = null;
		}
	};
	for (const event of events) {
		if (!byRetention(event)) {
			const deletion = deletions.get(event);
			const removal = removals.get(event);
			const together = (deletion ?? removal)?.events ?? [event];
			if (together[0] !== event) {
				continue;
			}
			close();
			if (together.length === 1) {
				entries.push({ event });
			} else if (deletion !== undefined) {
				entries.push({ deletion });
			} else if (removal !== undefined) {
				entries.push({ removal });
			}
			continue;
		}
		const prefix = text(event.detail.namespace);
		if (run === null || !continues(run, prefix, event)) {
			close();
			run = { namespace: prefix, events: [] };
		}
		run.events.push(event);
	}
	close();
	return entries;
}

/** Whether a deletion of retention by the rules of `prefix` goes on `run`. */
function continues(run: Run, prefix: string, event: RegistryEvent): boolean {
	const last = run.events[run.events.length - 1];
	return prefix === run.namespace && between(event, last) <= RUN_GAP_MS;
}

/** The time from `earlier` to `later`, in milliseconds. */
function between(earlier: RegistryEvent, later: RegistryEvent): number {
	return new Date(later.at).getTime() - new Date(earlier.at).getTime();
}

/**
 * The deletes of a manifest by its digest in `events`, by each event that
 * they have there. One transaction wrote the events of one, so they have the
 * same time, but those of another request may lie between them. The tags of a
 * manifest come after it, so tags without one were deleted by their names.
 */
function deletionsIn(events: RegistryEvent[]): Map<RegistryEvent, Deletion> {
	const deletions = new Map<string, Deletion>();
	for (const event of events) {
		const digest = byRetention(event) ? null : deletedWith(event);
		if (digest !== null) {
			const key = JSON.stringify([event.at, event.actor, event.repository, digest]);
			const deletion = deletions.get(key) ?? { digest, events: [] };
			deletion.events.push(event);
			deletions.set(key, deletion);
		}
	}
	const ofManifests = [...deletions.values()].filter(({ events }) =>
		events.some(({ kind }) => kind === 'manifest.delete')
	);
	return new Map(
		ofManifests.flatMap((deletion) => deletion.events.map((event) => [event, deletion]))
	);
}

/**
 * The deletes of a repository in `events`, by each event that they have
 * there. Each event is at most {@link REMOVAL_GAP_MS} older than the one
 * before it of the same actor and repository, as the batches of a delete have
 * times of their own, and the events of other requests may lie between them.
 * The event that tells of the end of a delete is the newest of it.
 */
function removalsIn(events: RegistryEvent[]): Map<RegistryEvent, Removal> {
	const removals = new Map<RegistryEvent, Removal>();
	const latest = new Map<string, Removal>();
	for (const event of events) {
		const ends = endsRemoval(event);
		if (!ends && !wentWithRepository(event)) {
			continue;
		}
		const key = JSON.stringify([event.actor, event.repository]);
		let removal = latest.get(key);
		if (removal === undefined || ends || !reaches(removal, event)) {
			removal = { events: [] };
			latest.set(key, removal);
		}
		removal.events.push(event);
		removals.set(event, removal);
	}
	return removals;
}

/** Whether `event` is near enough to the oldest event of `removal` to go on it. */
function reaches({ events }: Removal, event: RegistryEvent): boolean {
	return between(event, events[events.length - 1]) <= REMOVAL_GAP_MS;
}

/**
 * The digest of the manifest whose delete deleted what `event` tells of, or
 * `null` for an event that no such delete has. What went along with
 * something that is no manifest is one of those.
 */
function deletedWith({ kind, digest, detail }: RegistryEvent): string | null {
	if (kind !== 'manifest.delete' && kind !== 'tag.delete') {
		return null;
	}
	const named = 'with' in detail ? text(detail.with) : (digest ?? '');
	return isDigest(named) ? named : null;
}

/**
 * The key of an entry in a list that grows at its end. That of a removal is
 * the one of its first event, which is an entry of its own until the page has
 * the others.
 */
export function entryKey(entry: Entry): string {
	if ('run' in entry) {
		return `run-${entry.run.events[0].id}`;
	}
	if ('deletion' in entry) {
		return `deletion-${entry.deletion.events[0].id}`;
	}
	if ('removal' in entry) {
		return `${entry.removal.events[0].id}`;
	}
	return `${entry.event.id}`;
}

/** What the deletions of a run did, as the rest of a sentence that `Retention` begins. */
export function describeRun(run: Run): Part[] {
	const tags = run.events.filter((event) => event.kind === 'tag.delete').length;
	const manifests = run.events.length - tags;
	const repositories = new Set(run.events.map((event) => event.repository)).size;
	const deleted = [
		...(tags > 0 ? [counted(tags, 'tag')] : []),
		...(manifests > 0 ? [counted(manifests, 'manifest')] : [])
	];
	return [
		{ text: `deleted ${list(deleted)} in ${counted(repositories, 'repository', 'repositories')}` },
		{ text: ' by the rules of ' },
		name(prefixName(run.namespace))
	];
}

/**
 * What a delete deleted, as the rest of a sentence that who did it begins.
 * No part of it links, and the digest is cut short: a press on the sentence
 * opens the list of the events, which has the links and the whole digest.
 */
export function describeDeletion({ digest, events }: Deletion): Part[] {
	const tags = events.filter((event) => event.kind === 'tag.delete').length;
	const others = events.filter(
		(event) => event.kind === 'manifest.delete' && event.digest !== digest
	).length;
	return [
		{ text: 'deleted the manifest ' },
		name(shortDigest(digest)),
		{ text: ' from ' },
		name(events[0].repository ?? ''),
		{ text: wentWith(tags, others, 'other manifest') }
	];
}

/**
 * What a delete of a repository did, as the rest of a sentence that who did it
 * begins. Without the event of its end it is running or failed, and what the
 * page has of it says nothing of how much it deletes.
 */
export function describeRemoval({ events }: Removal): Part[] {
	const [newest] = events;
	return endsRemoval(newest)
		? describe(newest)
		: [{ text: 'began to delete the repository ' }, name(newest.repository ?? '')];
}

/** The retention rules that a `retention.set` event set, when it set any. */
export function rulesOf(event: RegistryEvent): unknown {
	const { rules } = event.detail;
	if (event.kind !== 'retention.set' || typeof rules !== 'object' || rules === null) {
		return null;
	}
	return Object.keys(rules).length === 0 ? null : rules;
}

/** The description that a `repository.update` event gave its repository, unless it removed it. */
export function descriptionOf({ kind, detail }: RegistryEvent): string | null {
	return (kind === 'repository.update' && text(detail.description)) || null;
}
