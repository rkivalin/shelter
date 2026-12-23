import { describe, expect, it } from 'vitest';
import {
	afterDeleting,
	afterMaking,
	beforeDeleting,
	exampleIn,
	isNeeded,
	matching,
	tabsOf,
	takes,
	takesNow
} from './namespaces.js';
import type { Phrase } from './phrase.js';
import type { Namespace, Visibility } from './types.js';

function namespace(prefix: string): Namespace {
	return {
		id: 3,
		prefix,
		visibility: 'private',
		created_at: '2026-10-15T07:44:52Z',
		permissions: ['pull', 'push', 'delete', 'admin'],
		repositories: 5
	};
}

function words(phrase: Phrase): string {
	return phrase.map((part) => (typeof part === 'string' ? part : part.name)).join('');
}

describe('matching', () => {
	const found = (search: string) =>
		matching(['', 'team/', 'team/web/', 'tools'].map(namespace), search).map((each) => each.prefix);

	it('finds a part of a prefix, in upper or lower case', () => {
		expect(found(' Team/')).toEqual(['team/', 'team/web/']);
		expect(found('none')).toEqual([]);
		expect(found('')).toHaveLength(4);
	});

	it('finds the root namespace by the name that it shows under', () => {
		expect(found('root')).toEqual(['']);
	});
});

describe('tabsOf', () => {
	it('gives an admin of the namespace four tabs, the repositories first', () => {
		expect(tabsOf(namespace('team/')).map(({ name, href }) => [name, href])).toEqual([
			['Repositories', '/namespaces/3'],
			['Access', '/namespaces/3/access'],
			['Retention', '/namespaces/3/retention'],
			['Settings', '/namespaces/3/settings']
		]);
	});

	it('gives nobody else any', () => {
		expect(tabsOf({ ...namespace('team/'), permissions: ['pull', 'push', 'delete'] })).toEqual([]);
	});
});

describe('takesNow', () => {
	it('tells the root namespace, a prefix and a single repository apart', () => {
		const text = (prefix: string) => words(takesNow(prefix));
		expect(text('')).toBe('The repositories that no other namespace takes.');
		expect(text('team/')).toBe(
			'The repositories whose names begin with team/, unless a longer prefix takes them.'
		);
		expect(text('team/app')).toBe('The repository team/app alone.');
	});
});

describe('exampleIn', () => {
	it('is a repository that the namespace takes', () => {
		expect(['', 'team/', 'team/app'].map(exampleIn)).toEqual(['app', 'team/app', 'team/app']);
	});
});

describe('takes', () => {
	it('tells the root namespace, a prefix and a single repository apart', () => {
		const text = (prefix: string) => words(takes(prefix));
		expect(text('')).toMatch(/^Empty: the root namespace/);
		expect(text('team/')).toBe('Takes the repositories whose names begin with team/.');
		expect(text('team/app')).toMatch(/^Takes the repository team\/app alone\./);
	});
});

describe('afterMaking', () => {
	it('says how many repositories become public', () => {
		expect(afterMaking('public', 5)[0]).toBe(
			'Anyone may then pull from its 5 repositories without signing in, and sees them in the list of repositories.'
		);
		expect(afterMaking('public', 1)[0]).toBe(
			'Anyone may then pull from its repository without signing in, and sees it in the list of repositories.'
		);
		expect(afterMaking('public', 0)[0]).toBe(
			'Anyone may then pull from the repositories it gets without signing in, and sees them in the list of repositories.'
		);
	});

	it('says that what was pulled while it is public stays pulled', () => {
		expect(afterMaking('public', 5).slice(1)).toEqual([
			'You can make it private again. What was pulled until then stays with whoever pulled it.'
		]);
	});

	it('says how many repositories become private', () => {
		const first = (repositories: number) => afterMaking('private', repositories)[0].split('. ')[0];
		expect([5, 1, 0].map(first)).toEqual([
			'Only the principals with a grant here, and global admins, may pull from its 5 repositories from then on',
			'Only the principals with a grant here, and global admins, may pull from its repository from then on',
			'Only the principals with a grant here, and global admins, may pull from then on'
		]);
	});
});

describe('isNeeded', () => {
	it('is a namespace with repositories that no other one takes', () => {
		expect(isNeeded({ repositories: 1, outer: null })).toBe(true);
		expect(isNeeded({ repositories: 0, outer: null })).toBe(false);
		expect(isNeeded({ repositories: 1, outer: { id: 1, prefix: '' } })).toBe(false);
	});

	it('is none that the viewer is no global admin for', () => {
		expect(isNeeded({ repositories: 1 })).toBe(false);
	});
});

describe('beforeDeleting', () => {
	it('names the root namespace, but not to the root namespace', () => {
		expect(beforeDeleting('team/', 5)).toBe(
			'Create a namespace that takes them first, such as the root namespace, which has an empty prefix.'
		);
		expect(beforeDeleting('team/', 1)).toBe(
			'Create a namespace that takes it first, such as the root namespace, which has an empty prefix.'
		);
		expect(beforeDeleting('', 5)).toBe('Create namespaces that take them first.');
		expect(beforeDeleting('', 1)).toBe('Create a namespace that takes it first.');
	});
});

describe('afterDeleting', () => {
	const text = (
		repositories: number,
		prefix: string | null,
		grants: number,
		visibility: Visibility = 'private',
		then: Visibility | null = 'private'
	) =>
		afterDeleting(
			{ visibility, repositories, outer: prefix === null ? null : { id: 1, prefix } },
			grants,
			then
		).map(words);

	it('says what goes and where the repositories move', () => {
		expect(text(5, 'team/', 3)).toEqual([
			'Its 3 grants and its retention rules are deleted for good.',
			'Its 5 repositories move to team/, and the visibility, the grants and the rules there apply to them from then on.'
		]);
		expect(text(1, '', 1)).toEqual([
			'Its grant and its retention rules are deleted for good.',
			'Its repository moves to (root), and the visibility, the grants and the rules there apply to it from then on.'
		]);
	});

	it('says when private repositories become public', () => {
		expect(text(5, 'team/', 0, 'private', 'public')[2]).toBe(
			'team/ is public: anyone may then pull from them without signing in, and sees them in the list of repositories.'
		);
		expect(text(1, 'team/', 0, 'private', 'public')[2]).toBe(
			'team/ is public: anyone may then pull from it without signing in, and sees it in the list of repositories.'
		);
	});

	it('says when public repositories become private', () => {
		expect(text(5, 'team/', 0, 'public', 'private')[2]).toBe(
			'team/ is private: only the principals with a grant there, and global admins, may pull from them from then on. Clients learn of it when they next ask for a registry token, within 5 minutes.'
		);
	});

	it('says no more of a visibility that stays or that it does not know', () => {
		expect(text(5, 'team/', 0, 'public', 'public')).toHaveLength(2);
		expect(text(5, 'team/', 0, 'private', null)).toHaveLength(2);
		expect(text(5, 'team/', 0, 'public', null)).toHaveLength(2);
	});

	it('says when nothing moves', () => {
		expect(text(0, null, 0)).toEqual([
			'Its retention rules are deleted for good.',
			'It has no repositories.'
		]);
		expect(text(0, 'team/', 0, 'private', 'public')).toHaveLength(2);
	});
});
