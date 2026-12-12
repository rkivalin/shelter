import { describe, expect, it } from 'vitest';
import { given, givenBy, same, toggle } from './permissions.js';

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
	it('keeps a grant as it was granted, in the documented order', () => {
		expect(toggle(['delete'], 'push', true)).toEqual(['push', 'delete']);
		expect(toggle(['pull', 'push'], 'push', false)).toEqual(['pull']);
		expect(toggle(['push'], 'push', false)).toEqual([]);
		expect(toggle(['admin'], 'admin', true)).toEqual(['admin']);
	});
});

describe('same', () => {
	it('compares the permissions as granted', () => {
		expect(same(['push', 'pull'], ['pull', 'push'])).toBe(true);
		expect(same(['push'], ['pull', 'push'])).toBe(false);
		expect(same([], [])).toBe(true);
	});
});
