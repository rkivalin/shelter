import { describe, expect, it } from 'vitest';
import { afterDeleting, logsIn, tabsOf } from './principals.js';

describe('tabsOf', () => {
	const names = (id: number, viewer: { id: number; admin: boolean } | null) =>
		tabsOf({ id }, viewer).map(({ name, href }) => [name, href]);

	it('gives a global admin every tab of another principal', () => {
		expect(names(6, { id: 1, admin: true })).toEqual([
			['Grants', '/principals/6'],
			['Tokens', '/principals/6/tokens'],
			['Settings', '/principals/6/settings']
		]);
	});

	it('gives nobody the settings of itself', () => {
		const own = [
			['Grants', '/principals/6'],
			['Tokens', '/principals/6/tokens']
		];
		expect(names(6, { id: 6, admin: true })).toEqual(own);
		expect(names(6, { id: 6, admin: false })).toEqual(own);
	});

	it('gives none to who sees the grants alone', () => {
		expect(names(6, { id: 2, admin: false })).toEqual([]);
		expect(names(6, null)).toEqual([]);
	});
});

describe('logsIn', () => {
	const robot = { kind: 'robot', disabled: false, managed: false } as const;

	it('says how each kind of principal logs in', () => {
		expect(logsIn(robot)).toBe('logs in with an access token');
		expect(logsIn({ ...robot, managed: true })).toBe(
			'logs in with its password or an access token'
		);
		expect(logsIn({ ...robot, kind: 'user' })).toBe('signs in through single sign-on');
	});

	it('says what lets a disabled one log in again', () => {
		expect(logsIn({ ...robot, kind: 'user', disabled: true })).toBe(
			'logs in nowhere until it is enabled'
		);
		expect(logsIn({ ...robot, managed: true, disabled: true })).toBe(
			'logs in nowhere until the principals file has it again'
		);
	});
});

describe('afterDeleting', () => {
	it('counts what goes with a principal', () => {
		expect(afterDeleting(2, 7)).toBe(
			'Its 2 tokens and its 7 grants are deleted with it, for good. What it pushed stays.'
		);
		expect(afterDeleting(1, 1)).toBe(
			'Its token and its grant are deleted with it, for good. What it pushed stays.'
		);
		expect(afterDeleting(0, 1)).toBe(
			'Its grant is deleted with it, for good. What it pushed stays.'
		);
		expect(afterDeleting(0, 0)).toBe('It has no token and no grant. What it pushed stays.');
	});
});
