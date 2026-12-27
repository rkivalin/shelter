import { describe, expect, it } from 'vitest';
import {
	REMOVAL_GAP_MS,
	ROUNDS,
	RUN_GAP_MS,
	SHOWN,
	actorOf,
	activityPath,
	describe as describeEvent,
	describeDeletion,
	describeRemoval,
	describeRun,
	descriptionOf,
	entryKey,
	eventsPath,
	filterOf,
	fold,
	gather,
	nothingFound,
	rulesOf,
	typeOf,
	type Part
} from './activity.js';
import type { RegistryEvent, RegistryEvents } from './types.js';

const DIGEST = 'sha256:e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855';

const LISTED = `sha256:${'a'.repeat(64)}`;

let ids = 0;

function event(fields: Partial<RegistryEvent>): RegistryEvent {
	ids += 1;
	return {
		id: ids,
		at: '2026-12-12T21:40:07.000000Z',
		actor: 'ci',
		kind: 'tag.push',
		repository: null,
		tag: null,
		digest: null,
		detail: {},
		namespace_id: null,
		principal_id: null,
		...fields
	};
}

function pushed(repository: string, tag: string): RegistryEvent {
	return event({ kind: 'tag.push', repository, tag, digest: DIGEST });
}

function retained(namespace: string, kind: string, at: string, repository = 'team/app') {
	return event({
		actor: null,
		kind,
		repository,
		tag: kind === 'tag.delete' ? 'v1' : null,
		digest: DIGEST,
		at,
		detail: { by: 'retention', namespace }
	});
}

/** The deletion of a manifest from `team/app`, along with the one that `along` names. */
function gone(digest: string, along?: string, fields: Partial<RegistryEvent> = {}): RegistryEvent {
	const detail = along === undefined ? {} : { with: along };
	return event({ kind: 'manifest.delete', repository: 'team/app', digest, detail, ...fields });
}

/** The deletion of the tag `tag` of `team/app`, which named {@link DIGEST}. */
function untagged(tag: string, fields: Partial<RegistryEvent> = {}): RegistryEvent {
	return event({ kind: 'tag.delete', repository: 'team/app', tag, digest: DIGEST, ...fields });
}

/** The deletion of a tag or a manifest of `team/app` along with the repository. */
function taken(kind: 'tag.delete' | 'manifest.delete', fields: Partial<RegistryEvent> = {}) {
	const tag = kind === 'tag.delete' ? 'v1' : null;
	const detail = { with: 'repository' };
	return event({ kind, repository: 'team/app', tag, digest: DIGEST, detail, ...fields });
}

/** The end of a delete of `team/app`, which took that many tags and manifests. */
function removed(tags: number, manifests: number, fields: Partial<RegistryEvent> = {}) {
	const detail = { tags, manifests };
	return event({ kind: 'repository.delete', repository: 'team/app', detail, ...fields });
}

function change(kind: string, detail: Record<string, unknown>, fields = {}): RegistryEvent {
	return event({ actor: 'dev-admin', kind, detail, ...fields });
}

/** The sentence that `parts` make, with the links in brackets after what links. */
function read(parts: Part[]): string {
	return parts.map((part) => (part.href ? `${part.text} [${part.href}]` : part.text)).join('');
}

describe('typeOf', () => {
	it('reads the type that the page shows', () => {
		expect(typeOf('pushes')).toBe('pushes');
		expect(typeOf('changes')).toBe('changes');
		for (const value of [null, '', 'push', 'Pushes', 'tag.push']) {
			expect(typeOf(value), `${value}`).toBe('');
		}
	});
});

describe('filterOf', () => {
	const read = (query: string) => filterOf(new URLSearchParams(query));

	it('reads what the page shows from its address', () => {
		expect(read('')).toEqual({ type: '', search: '' });
		expect(read('type=pushes&search=+app+')).toEqual({ type: 'pushes', search: 'app' });
	});

	it('takes the name of one repository for a search', () => {
		expect(read('repository=library/app&type=retention')).toEqual({
			type: 'retention',
			search: 'library/app'
		});
		expect(read('repository=library/app&search=web').search).toBe('web');
		expect(read('repository=library/app&search=').search).toBe('library/app');
	});
});

describe('nothingFound', () => {
	it('says what was searched for', () => {
		expect(nothingFound({ type: '', search: 'not a name' }, false)).toBe(
			'No event that you may see concerns a repository with “not a name” in its name.'
		);
		expect(nothingFound({ type: 'pushes', search: 'web' }, true)).toBe(
			'No recent push that you may see concerns a repository with “web” in its name.'
		);
		expect(nothingFound({ type: 'deletions', search: 'web' }, false)).toMatch(/^No deletion that/);
		expect(nothingFound({ type: 'retention', search: 'web' }, false)).toMatch(
			/^No deletion by retention that/
		);
	});

	it('says which changes a search finds', () => {
		expect(nothingFound({ type: 'changes', search: 'web' }, false)).toBe(
			'No change that you may see concerns a repository with “web” in its name. Of the changes, only those of descriptions concern one.'
		);
		expect(nothingFound({ type: 'changes', search: 'web' }, true)).toMatch(
			/^No recent change that/
		);
	});

	it('tells the end of the history from where the page stopped looking', () => {
		const all = { type: '', search: '' } as const;
		expect(nothingFound(all, true)).toBe(
			'None of the most recent events concern what you may see.'
		);
		expect(nothingFound(all, false)).toBe('Nothing of this kind has happened that you may see.');
	});
});

describe('activityPath and eventsPath', () => {
	it('carry the filter of the page', () => {
		expect(activityPath({ type: '', search: '' })).toBe('/activity');
		expect(activityPath({ type: 'retention', search: 'library/app' })).toBe(
			'/activity?type=retention&search=library%2Fapp'
		);
		expect(activityPath({ type: 'pushes', search: ' web ' })).toBe(
			'/activity?type=pushes&search=web'
		);
		expect(eventsPath({ type: '', search: '' }, null)).toBe('/api/v1/events');
		expect(eventsPath({ type: 'pushes', search: '' }, '42')).toBe(
			'/api/v1/events?type=pushes&after=42'
		);
		expect(eventsPath({ type: '', search: 'library/app' }, null)).toBe(
			'/api/v1/events?search=library%2Fapp'
		);
	});
});

describe('gather', () => {
	function pages(...pages: RegistryEvents[]) {
		const asked: (string | null)[] = [];
		const read = async (after: string | null) => {
			asked.push(after);
			return pages[asked.length - 1];
		};
		return { asked, read };
	}

	it('reads one page when it has enough events', async () => {
		const page = { events: Array.from({ length: SHOWN }, () => pushed('a', 'v1')), next: '7' };
		const { asked, read } = pages(page);
		expect(await gather(read, null)).toEqual(page);
		expect(asked).toEqual([null]);
	});

	it('reads on while the pages have few events, up to the end', async () => {
		const [a, b] = [pushed('a', 'v1'), pushed('a', 'v2')];
		const { asked, read } = pages(
			{ events: [a], next: '90' },
			{ events: [], next: '80' },
			{ events: [b], next: null }
		);
		expect(await gather(read, '100')).toEqual({ events: [a, b], next: null });
		expect(asked).toEqual(['100', '90', '80']);
	});

	it('counts a run of retention as one entry', async () => {
		const at = '2026-12-12T21:40:07Z';
		const run = Array.from({ length: SHOWN }, () => retained('team/', 'tag.delete', at));
		const after = Array.from({ length: SHOWN - 1 }, () => pushed('a', 'v1'));
		const { asked, read } = pages(
			{ events: run, next: '90' },
			{ events: after, next: '80' },
			{ events: [], next: null }
		);
		expect(await gather(read, null)).toEqual({ events: [...run, ...after], next: '80' });
		expect(asked).toEqual([null, '90']);
	});

	it('counts the events of one delete as one entry', async () => {
		const tags = Array.from({ length: SHOWN }, (_, n) => untagged(`v${n}`));
		const { asked, read } = pages(
			{ events: [gone(DIGEST), ...tags], next: '90' },
			{ events: [], next: null }
		);
		expect((await gather(read, null)).events).toHaveLength(SHOWN + 1);
		expect(asked).toEqual([null, '90']);
	});

	it('reads on where a page cuts a delete, up to its end', async () => {
		const pushes = Array.from({ length: SHOWN }, () => pushed('a', 'v1'));
		const [listed, named] = [gone(LISTED, DIGEST), gone(DIGEST)];
		const tags = ['v3', 'v2', 'v1'].map((tag) => untagged(tag));
		const whole = [...pushes, listed, named, ...tags];
		for (const cut of [listed, named, tags[0]]) {
			const at = whole.indexOf(cut) + 1;
			const { asked, read } = pages(
				{ events: whole.slice(0, at), next: '90' },
				{ events: [...whole.slice(at), pushes[0]], next: '80' },
				{ events: [], next: null }
			);
			const { events, next } = await gather(read, null);
			expect(asked).toEqual([null, '90']);
			expect(next).toBe('80');
			expect(fold(events)[SHOWN]).toEqual({
				deletion: { digest: DIGEST, events: [listed, named, ...tags] }
			});
		}
	});

	it('does not read on after what is no part of the delete of a manifest', async () => {
		const pushes = Array.from({ length: SHOWN }, () => pushed('a', 'v1'));
		const at = '2026-12-12T21:40:07.000000Z';
		for (const last of [
			untagged('v1'),
			gone(LISTED, 'team/app'),
			taken('tag.delete'),
			removed(0, 1),
			retained('team/', 'manifest.delete', at)
		]) {
			const { asked, read } = pages({ events: [...pushes, last], next: '90' });
			expect((await gather(read, null)).next).toBe('90');
			expect(asked).toEqual([null]);
		}
	});

	it('does not look for the rest of a delete past a page without events', async () => {
		const pushes = Array.from({ length: SHOWN }, () => pushed('a', 'v1'));
		const { asked, read } = pages(
			{ events: [...pushes, gone(DIGEST)], next: '90' },
			{ events: [], next: '80' }
		);
		expect((await gather(read, null)).next).toBe('80');
		expect(asked).toEqual([null, '90']);
	});

	it('stops after a few pages and says where to go on from', async () => {
		const empty = Array.from({ length: ROUNDS + 1 }, (_, n) => ({ events: [], next: `${n}` }));
		const { asked, read } = pages(...empty);
		expect(await gather(read, null)).toEqual({ events: [], next: `${ROUNDS - 1}` });
		expect(asked).toHaveLength(ROUNDS);
	});
});

describe('actorOf', () => {
	it('names who made the change', () => {
		expect(actorOf(pushed('a', 'v1'))).toBe('ci');
		expect(actorOf(retained('team/', 'tag.delete', '2026-12-12T21:40:07Z'))).toBe('Retention');
		expect(actorOf(event({ actor: null }))).toBe('A client without credentials');
	});
});

describe('describe', () => {
	it('tells what happened in a repository, with links', () => {
		const at = '2026-12-12T21:40:07Z';
		const cases: [RegistryEvent, string][] = [
			[
				pushed('library/app', 'v1'),
				`pushed library/app:v1 [/repositories/library/app/-/manifests/${DIGEST}] ${DIGEST} [/repositories/library/app/-/manifests/${DIGEST}]`
			],
			[
				event({ kind: 'tag.delete', repository: 'library/app', tag: 'v1', digest: DIGEST }),
				`deleted the tag library/app:v1 [/repositories/library/app] ${DIGEST}`
			],
			[
				event({ kind: 'manifest.delete', repository: 'library/app', digest: DIGEST }),
				`deleted the manifest ${DIGEST} from library/app [/repositories/library/app]`
			],
			[
				event({ kind: 'blob.delete', repository: 'library/app', digest: DIGEST }),
				`deleted the blob ${DIGEST} from library/app [/repositories/library/app]`
			],
			[
				retained('team/', 'tag.delete', at),
				`deleted the tag team/app:v1 [/repositories/team/app] ${DIGEST} by the rules of team/`
			],
			[
				retained('', 'manifest.delete', at),
				`deleted the manifest ${DIGEST} from team/app [/repositories/team/app] by the rules of (root)`
			]
		];
		for (const [given, sentence] of cases) {
			expect(read(describeEvent(given)), given.kind).toBe(sentence);
		}
		expect(read(describeEvent(retained('team/', 'tag.delete', at), false))).toBe(
			`deleted the tag team/app:v1 [/repositories/team/app] ${DIGEST}`
		);
		const deleted = event({ kind: 'blob.delete', repository: 'library/app', digest: DIGEST });
		expect(describeEvent(deleted)[1]).toEqual({ text: DIGEST, kind: 'digest' });
	});

	it('names the manifest that another one went along with', () => {
		const from = `deleted the manifest ${LISTED} from team/app [/repositories/team/app]`;
		const along = describeEvent(gone(LISTED, DIGEST));
		expect(read(along)).toBe(`${from} along with the manifest ${DIGEST}`);
		expect(along.at(-1)).toEqual({ text: DIGEST, kind: 'digest' });
		expect(read(describeEvent(gone(LISTED, DIGEST), false))).toBe(from);
		expect(read(describeEvent(gone(LISTED, 'team/app')))).toBe(from);
	});

	it('tells that a tag or a manifest went with its repository', () => {
		const said = (kind: 'tag.delete' | 'manifest.delete', alone: boolean) =>
			read(describeEvent(taken(kind), alone));
		const tag = `deleted the tag team/app:v1 ${DIGEST}`;
		expect(said('tag.delete', true)).toBe(`${tag} along with its repository`);
		expect(said('tag.delete', false)).toBe(tag);
		const manifest = `deleted the manifest ${DIGEST} from team/app`;
		expect(said('manifest.delete', true)).toBe(`${manifest} along with its repository`);
		expect(said('manifest.delete', false)).toBe(manifest);
	});

	it('tells what a delete of a repository took, unless it was nothing', () => {
		const said = (tags: number, manifests: number) => read(describeEvent(removed(tags, manifests)));
		expect(said(3, 2)).toBe('deleted the repository team/app, with 3 tags and 2 manifests');
		expect(said(0, 1)).toBe('deleted the repository team/app, with 1 manifest');
		expect(said(0, 0)).toBe('deleted the repository team/app');
	});

	it('tells whether a description was changed or removed', () => {
		const said = (detail: Record<string, unknown>) =>
			read(describeEvent(change('repository.update', detail, { repository: 'team/app' })));
		const of = 'the description of team/app [/repositories/team/app]';
		expect(said({ description: 'The app.' })).toBe(`changed ${of}`);
		expect(said({ description: '' })).toBe(`removed ${of}`);
	});

	it('tells what an administrative change did, with links to what still has the name', () => {
		const linked = { namespace_id: 3, principal_id: 5 };
		const cases: [RegistryEvent, string][] = [
			[
				change('namespace.create', { namespace: 'team/', visibility: 'private' }, linked),
				'created the private namespace team/ [/namespaces/3]'
			],
			[
				change('namespace.update', { namespace: '', visibility: 'public' }, linked),
				'made the namespace (root) [/namespaces/3] public'
			],
			[change('namespace.delete', { namespace: 'team/' }), 'deleted the namespace team/'],
			[
				change(
					'grant.set',
					{ namespace: 'team/', principal: 'ci', permissions: ['pull', 'delete', 'admin'] },
					linked
				),
				'granted ci [/principals/5] pull, push, delete and admin in team/ [/namespaces/3]'
			],
			[
				change('grant.set', { namespace: 'team/', principal: 'ci', permissions: ['admin'] }),
				'granted ci pull, push, delete and admin in team/'
			],
			[
				change('grant.set', { namespace: 'team/', principal: 'ci', permissions: ['push'] }),
				'granted ci pull and push in team/'
			],
			[
				change('grant.set', { namespace: '', principal: 'ci', permissions: ['delete', 'read'] }),
				'granted ci delete in (root)'
			],
			[
				change('grant.delete', { namespace: 'team/', principal: 'ci' }, linked),
				'removed the grant of ci [/principals/5] in team/ [/namespaces/3]'
			],
			[
				change('retention.set', { namespace: 'team/', rules: { keep: [] } }, linked),
				'set the retention rules of team/ [/namespaces/3]'
			],
			[
				change('retention.set', { namespace: 'team/', rules: {} }),
				'removed the retention rules of team/'
			],
			[
				change('principal.create', { principal: 'ci', kind: 'robot', admin: false }, linked),
				'created the robot ci [/principals/5]'
			],
			[
				change('principal.create', { principal: 'ops', kind: 'robot', admin: true }),
				'created the robot ops as a global admin'
			],
			[
				change(
					'principal.create',
					{ principal: 'a@example.com', kind: 'user', admin: true },
					{ actor: 'a@example.com' }
				),
				'signed in for the first time, as a global admin'
			],
			[
				change(
					'principal.update',
					{ principal: 'a@old.example.com', name: 'a@example.com' },
					{ actor: 'a@example.com', principal_id: 5 }
				),
				'renamed a@old.example.com to a@example.com [/principals/5]'
			],
			[
				change('principal.update', { principal: 'ci', admin: true, disabled: true }, linked),
				'made ci [/principals/5] a global admin and disabled ci [/principals/5]'
			],
			[
				change('principal.update', { principal: 'ci', admin: false }),
				'made ci no longer a global admin'
			],
			[change('principal.update', { principal: 'ci', disabled: false }), 'enabled ci'],
			[change('principal.update', { principal: 'ci' }), 'changed ci'],
			[change('principal.delete', { principal: 'ci', kind: 'robot' }), 'deleted the robot ci'],
			[
				change(
					'token.create',
					{ principal: 'ci', token: 'deploy', expires_at: '2027-03-01T10:00:00Z' },
					linked
				),
				'created the token deploy of ci [/principals/5], which expires on 2027-03-01'
			],
			[
				change('token.create', { principal: 'ci', token: 'deploy' }),
				'created the token deploy of ci, which never expires'
			],
			[
				change('token.delete', { principal: 'ci', token: 'deploy' }),
				'deleted the token deploy of ci'
			],
			[change('webhook.create', { url: 'https://example.com' }), 'recorded webhook.create']
		];
		for (const [given, sentence] of cases) {
			expect(read(describeEvent(given)), given.kind).toBe(sentence);
		}
	});

	it('takes a detail that lacks what it should have', () => {
		expect(read(describeEvent(change('grant.set', {})))).toMatch(/^granted +in \(root\)$/);
		expect(read(describeEvent(change('principal.delete', {})))).toBe('deleted the principal ');
	});
});

describe('fold', () => {
	const at = (minutes: number) => new Date(Date.UTC(2026, 11, 12, 21, 0) - minutes * 60_000);

	it('folds the deletions of retention by the rules of a namespace that follow each other', () => {
		const push = pushed('library/app', 'v1');
		const first = retained('team/', 'tag.delete', at(1).toISOString(), 'team/a');
		const second = retained('team/', 'manifest.delete', at(2).toISOString(), 'team/b');
		const third = retained('team/', 'tag.delete', at(3).toISOString(), 'team/a');
		const other = retained('other/', 'tag.delete', at(4).toISOString());
		const later = retained('other/', 'tag.delete', at(5 + RUN_GAP_MS / 60_000).toISOString());
		const alone = retained('team/', 'tag.delete', at(60).toISOString());
		const change = event({ kind: 'grant.set', detail: { namespace: 'team/' } });

		const entries = fold([push, first, second, third, other, later, change, alone]);
		expect(entries).toEqual([
			{ event: push },
			{ run: { namespace: 'team/', events: [first, second, third] } },
			{ event: other },
			{ event: later },
			{ event: change },
			{ event: alone }
		]);
		expect(entries.map(entryKey)).toEqual([
			`${push.id}`,
			`run-${first.id}`,
			`${other.id}`,
			`${later.id}`,
			`${change.id}`,
			`${alone.id}`
		]);
		expect(fold([])).toEqual([]);
	});

	it('folds the events of one delete, whatever lies between them', () => {
		const push = pushed('team/app', 'v3');
		const events = [gone(LISTED, DIGEST), push, gone(DIGEST), untagged('v2'), untagged('v1')];
		const [listed, , named, second, first] = events;
		const entries = fold(events);
		expect(entries).toEqual([
			{ deletion: { digest: DIGEST, events: [listed, named, second, first] } },
			{ event: push }
		]);
		expect(entries.map(entryKey)).toEqual([`deletion-${listed.id}`, `${push.id}`]);
	});

	it('leaves an event alone that is not of the same delete', () => {
		const other = { at: '2026-12-12T21:40:07.000001Z' };
		const alone = [
			gone(DIGEST),
			untagged('v1', other),
			untagged('v1', { actor: 'dev-admin' }),
			untagged('v1', { repository: 'team/web' }),
			untagged('v1', { digest: LISTED }),
			event({ kind: 'blob.delete', repository: 'team/app', digest: DIGEST }),
			pushed('team/app', 'v1')
		];
		expect(fold(alone)).toEqual(alone.map((event) => ({ event })));
		// Deletes of the tags alone.
		const tags = [untagged('v2'), untagged('v1')];
		expect(fold(tags)).toEqual(tags.map((event) => ({ event })));
	});

	it('leaves alone what went along with something that is no manifest', () => {
		const along = { detail: { with: 'team/app' } };
		const events = [gone(LISTED, 'team/app'), gone(DIGEST, 'team/app'), untagged('v1', along)];
		expect(fold(events)).toEqual(events.map((event) => ({ event })));
	});

	it('leaves the runs of retention as they are', () => {
		const at = '2026-12-12T21:40:07.000000Z';
		const run = [retained('team/', 'manifest.delete', at), retained('team/', 'tag.delete', at)];
		const anonymous = gone(DIGEST, undefined, { actor: null });
		const deletion = [gone(DIGEST), untagged('v1')];
		expect(fold([...run, anonymous, ...deletion])).toEqual([
			{ run: { namespace: 'team/', events: run } },
			{ event: anonymous },
			{ deletion: { digest: DIGEST, events: deletion } }
		]);
	});

	it('goes on with a run of retention past an event that adds no entry', () => {
		const at = '2026-12-12T21:40:07.000000Z';
		const [a, b, c, d] = Array.from({ length: 4 }, () => retained('team/', 'tag.delete', at));
		const [named, tag] = [gone(DIGEST), untagged('v1')];
		expect(fold([a, b, named, c, tag, d])).toEqual([
			{ run: { namespace: 'team/', events: [a, b] } },
			{ deletion: { digest: DIGEST, events: [named, tag] } },
			{ run: { namespace: 'team/', events: [c, d] } }
		]);
	});

	describe('of a delete of a repository', () => {
		const GAP = REMOVAL_GAP_MS / 1000;
		const before = (seconds: number) => new Date(at(0).getTime() - seconds * 1000).toISOString();
		const lost = (seconds: number, fields: Partial<RegistryEvent> = {}) =>
			taken('manifest.delete', { at: before(seconds), ...fields });
		const ended = (seconds: number, fields: Partial<RegistryEvent> = {}) =>
			removed(3, 2, { at: before(seconds), ...fields });

		it('folds what went with the repository into its end, whatever lies between', () => {
			const push = { ...pushed('library/app', 'v1'), at: before(1) };
			const run = [2, 3].map((n) => retained('team/', 'tag.delete', before(n)));
			const web = [ended(1, { repository: 'team/web' }), lost(2, { repository: 'team/web' })];
			const admin = [ended(1, { actor: 'dev-admin' }), lost(2, { actor: 'dev-admin' })];
			const app = [ended(0), lost(GAP), lost(2 * GAP)];
			const [end, second, first] = app;
			const entries = fold([
				...[end, push, web[0], admin[0], run[0]],
				...[second, run[1], web[1], admin[1], first]
			]);
			expect(entries).toEqual([
				{ removal: { events: app } },
				{ event: push },
				{ removal: { events: web } },
				{ removal: { events: admin } },
				{ run: { namespace: 'team/', events: run } }
			]);
		});

		it('gives an event to the nearest end that is newer', () => {
			const [again, second, tried, first] = [ended(0), lost(1), ended(2), lost(3)];
			expect(fold([again, second, tried, first])).toEqual([
				{ removal: { events: [again, second] } },
				{ removal: { events: [tried, first] } }
			]);
			expect(fold([again, tried, first])).toEqual([
				{ event: again },
				{ removal: { events: [tried, first] } }
			]);
		});

		it('folds the events without an end, by the same gap', () => {
			const push = { ...pushed('library/app', 'v1'), at: before(1) };
			const running = [lost(0), lost(GAP)];
			const failed = [lost(2 * GAP + 0.001), lost(3 * GAP)];
			expect(fold([running[0], push, running[1], ...failed])).toEqual([
				{ removal: { events: running } },
				{ event: push },
				{ removal: { events: failed } }
			]);
			const [end, late] = [ended(0), lost(GAP + 0.001)];
			expect(fold([end, late])).toEqual([{ event: end }, { event: late }]);
		});

		it('keeps the key of an entry when more of its events arrive', () => {
			for (const newest of [ended(0), lost(0)]) {
				const pages = [[newest], [newest, lost(1)], [newest, lost(1), lost(2)]];
				const keys = pages.map((events) => fold(events).map(entryKey));
				expect(keys).toEqual([[`${newest.id}`], [`${newest.id}`], [`${newest.id}`]]);
			}
		});
	});

	it('tells what a delete of a repository deleted once it reached its end', () => {
		const events = [taken('manifest.delete'), taken('tag.delete')];
		const said = (...events: RegistryEvent[]) => read(describeRemoval({ events }));
		expect(said(removed(3, 2), ...events)).toBe(
			'deleted the repository team/app, with 3 tags and 2 manifests'
		);
		expect(said(...events)).toBe('began to delete the repository team/app');
	});

	it('tells what a delete deleted', () => {
		const said = (...events: RegistryEvent[]) => read(describeDeletion({ digest: DIGEST, events }));
		expect(said(gone(LISTED, DIGEST), gone(DIGEST), untagged('v2'), untagged('v1'))).toBe(
			'deleted the manifest sha256:e3b0c44298fc from team/app, with 2 tags and 1 other manifest'
		);
		expect(said(gone(DIGEST), untagged('v1'))).toBe(
			'deleted the manifest sha256:e3b0c44298fc from team/app, with 1 tag'
		);
	});

	it('tells what a run deleted', () => {
		const run = (kinds: string[], repositories: string[]) => ({
			namespace: 'team/',
			events: kinds.map((kind, n) =>
				retained('team/', kind, at(n).toISOString(), repositories[n % repositories.length])
			)
		});
		expect(
			read(describeRun(run(['tag.delete', 'manifest.delete', 'tag.delete'], ['team/a', 'team/b'])))
		).toBe('deleted 2 tags and 1 manifest in 2 repositories by the rules of team/');
		expect(read(describeRun(run(['tag.delete', 'tag.delete'], ['team/a'])))).toBe(
			'deleted 2 tags in 1 repository by the rules of team/'
		);
		expect(
			read(describeRun({ ...run(['manifest.delete', 'manifest.delete'], ['a']), namespace: '' }))
		).toBe('deleted 2 manifests in 1 repository by the rules of (root)');
	});
});

describe('descriptionOf', () => {
	it('gives the text that a change of a description set', () => {
		const text = 'The app.\n\n<b>And more</b>';
		const of = (kind: string, detail: Record<string, unknown>) =>
			descriptionOf(change(kind, detail, { repository: 'team/app' }));
		expect(of('repository.update', { description: text })).toBe(text);
		expect(of('repository.update', { description: '' })).toBeNull();
		expect(of('repository.update', {})).toBeNull();
		expect(of('repository.delete', { description: text })).toBeNull();
	});
});

describe('rulesOf', () => {
	it('gives the rules that a change of them set', () => {
		const rules = { keep: [{ pattern: '.*', most_recent: 5 }] };
		expect(rulesOf(change('retention.set', { namespace: 'team/', rules }))).toEqual(rules);
		expect(rulesOf(change('retention.set', { namespace: 'team/', rules: {} }))).toBeNull();
		expect(rulesOf(change('retention.set', { namespace: 'team/' }))).toBeNull();
		expect(rulesOf(change('grant.set', { rules }))).toBeNull();
	});
});
