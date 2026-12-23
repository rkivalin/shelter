import { describe, expect, it } from 'vitest';
import { boxesOf, fewest, given, givenBy, isPermission, lost, toggle } from './permissions.js';
import type { Permission } from './types.js';

describe('isPermission', () => {
	it('tells the names of permissions', () => {
		expect(['pull', 'push', 'delete', 'admin'].every(isPermission)).toBe(true);
		expect(['', 'Pull', 'read', '*'].some(isPermission)).toBe(false);
	});
});

describe('given', () => {
	it('adds what each granted permission includes', () => {
		expect(given([])).toEqual([]);
		expect(given(['pull'])).toEqual(['pull']);
		expect(given(['push'])).toEqual(['pull', 'push']);
		expect(given(['delete'])).toEqual(['delete']);
		expect(given(['delete', 'push'])).toEqual(['pull', 'push', 'delete']);
		expect(given(['admin'])).toEqual(['pull', 'push', 'delete', 'admin']);
	});
});

describe('fewest', () => {
	it('keeps only the permissions that no other one includes', () => {
		expect(fewest([])).toEqual([]);
		expect(fewest(['pull'])).toEqual(['pull']);
		expect(fewest(['pull', 'push'])).toEqual(['push']);
		expect(fewest(['delete', 'pull'])).toEqual(['pull', 'delete']);
		expect(fewest(['delete', 'push', 'pull'])).toEqual(['push', 'delete']);
		expect(fewest(['pull', 'admin'])).toEqual(['admin']);
		expect(fewest(['pull', 'push', 'delete', 'admin'])).toEqual(['admin']);
	});
});

describe('givenBy', () => {
	it('names the permission that includes another one', () => {
		expect(givenBy('pull', ['push'])).toBe('push');
		expect(givenBy('pull', ['pull', 'push'])).toBe('push');
		expect(givenBy('push', ['admin'])).toBe('admin');
		expect(givenBy('admin', ['admin'])).toBeNull();
		expect(givenBy('pull', ['pull', 'delete'])).toBeNull();
		expect(givenBy('delete', ['push'])).toBeNull();
	});
});

describe('toggle', () => {
	it('keeps the fewest permissions, in the documented order', () => {
		expect(toggle(['delete'], 'push', true)).toEqual(['push', 'delete']);
		expect(toggle(['pull', 'delete'], 'admin', true)).toEqual(['admin']);
		expect(toggle(['push'], 'push', false)).toEqual(['pull']);
		expect(toggle(['pull'], 'pull', false)).toEqual([]);
		expect(toggle(['admin'], 'admin', true)).toEqual(['admin']);
	});

	it('keeps what a permission that is taken away included', () => {
		expect(toggle(['admin'], 'admin', false)).toEqual(['push', 'delete']);
		expect(toggle(['push', 'delete'], 'delete', false)).toEqual(['push']);
	});

	it('takes nothing that another permission includes', () => {
		expect(toggle(['push'], 'pull', false)).toEqual(['push']);
		expect(toggle(['admin'], 'delete', false)).toEqual(['admin']);
	});
});

describe('boxesOf', () => {
	const shown = (granted: Permission[]) =>
		boxesOf(granted).map(({ permission, checked, by }) =>
			[`${checked ? '+' : '-'}${permission}`, ...(by === null ? [] : [by])].join(' by ')
		);

	it('checks what is chosen', () => {
		expect(shown([])).toEqual(['-pull', '-push', '-delete', '-admin']);
		expect(shown(['pull', 'delete'])).toEqual(['+pull', '-push', '+delete', '-admin']);
	});

	it('fixes what another checked box includes', () => {
		expect(shown(['push'])).toEqual(['+pull by push', '+push', '-delete', '-admin']);
		expect(shown(['admin'])).toEqual([
			'+pull by admin',
			'+push by admin',
			'+delete by admin',
			'+admin'
		]);
	});

	it('names the permission that is chosen, whatever the grant spells out', () => {
		expect(shown(['pull', 'push', 'admin'])).toEqual(shown(['admin']));
	});
});

describe('lost', () => {
	it('names everything that the grant gave', () => {
		expect(lost(['pull'], 'private')).toBe('pull');
		expect(lost(['push'], 'private')).toBe('pull or push');
		expect(lost(['admin'], 'private')).toBe('pull, push, delete or administer');
	});

	it('leaves out what anyone may do in a public namespace', () => {
		expect(lost(['push', 'delete'], 'public')).toBe('push or delete');
		expect(lost(['pull'], 'public')).toBeNull();
	});
});
