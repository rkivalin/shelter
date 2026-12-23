import { describe, expect, it } from 'vitest';
import { administersAny, currentLink, sectionOf, sectionsFor, wayBack } from './sections.js';
import type { Principal } from './types.js';

function principal(id: number, admin = false): Principal {
	return {
		id,
		name: 'ci',
		kind: 'robot',
		admin,
		disabled: false,
		managed: false,
		created_at: '2026-12-01T10:20:30Z'
	};
}

describe('administersAny', () => {
	it('is so for an admin of one namespace', () => {
		expect(
			administersAny([
				{ permissions: ['pull'] },
				{ permissions: ['pull', 'push', 'delete', 'admin'] }
			])
		).toBe(true);
	});

	it("isn't for anyone else", () => {
		expect(administersAny([])).toBe(false);
		expect(administersAny([{ permissions: [] }, { permissions: ['pull', 'push', 'delete'] }])).toBe(
			false
		);
	});
});

describe('sectionsFor', () => {
	const names = (viewer: Principal | null, readsPrincipals: boolean) =>
		sectionsFor(viewer, readsPrincipals).map((section) => section.name);

	it('shows the repositories alone without a viewer', () => {
		expect(names(null, false)).toEqual(['Repositories']);
	});

	it('shows the principals to who may read them only', () => {
		expect(names(principal(6), false)).toEqual(['Repositories', 'Namespaces', 'Activity']);
		expect(names(principal(6), true)).toEqual([
			'Repositories',
			'Namespaces',
			'Principals',
			'Activity'
		]);
	});
});

describe('sectionOf', () => {
	it.each([
		['/', 'Repositories'],
		['/repositories/library/app', 'Repositories'],
		['/repositories/namespaces/app/-/manifests/latest', 'Repositories'],
		['/namespaces', 'Namespaces'],
		['/namespaces/5', 'Namespaces'],
		['/namespaces/none/such', 'Namespaces'],
		['/principals/6', 'Principals'],
		['/activity', 'Activity']
	])('has %s under %s', (path, name) => {
		expect(sectionOf(path)?.name).toBe(name);
	});

	it.each(['/tokens', '/sign-in', '/namespaces-of-old', '/none'])('has %s under none', (path) => {
		expect(sectionOf(path)).toBeNull();
	});
});

describe('wayBack', () => {
	it('is the section of the page', () => {
		const shown = sectionsFor(principal(6), true);
		expect(wayBack('/namespaces/99', shown).name).toBe('Namespaces');
		expect(wayBack('/principals/99', shown).name).toBe('Principals');
		expect(wayBack('/activity', shown).name).toBe('Activity');
		expect(wayBack('/repositories/library/none', shown).name).toBe('Repositories');
	});

	it('is the repositories where the header has no link to that section', () => {
		expect(wayBack('/principals/99', sectionsFor(principal(6), false)).name).toBe('Repositories');
		expect(wayBack('/namespaces/99', sectionsFor(null, false)).name).toBe('Repositories');
	});

	it('is the repositories for a page of no section', () => {
		expect(wayBack('/none', sectionsFor(principal(6), true)).name).toBe('Repositories');
		expect(wayBack('/tokens', sectionsFor(principal(6), true)).name).toBe('Repositories');
	});
});

describe('currentLink', () => {
	it('is that of the section', () => {
		expect(currentLink('/repositories/library/app', null)).toBe('/');
		expect(currentLink('/namespaces/6', principal(6))).toBe('/namespaces');
		expect(currentLink('/principals', principal(6, true))).toBe('/principals');
		expect(currentLink('/principals/7', principal(6, true))).toBe('/principals');
	});

	it("is the viewer's name on its own page, and no section", () => {
		expect(currentLink('/principals/6', principal(6, true))).toBe('/principals/6');
		expect(currentLink('/principals/6/settings', principal(6))).toBe('/principals/6');
		expect(currentLink('/principals/61', principal(6, true))).toBe('/principals');
	});

	it("is that of the viewer's tokens on their tab", () => {
		expect(currentLink('/principals/6/tokens', principal(6))).toBe('/principals/6/tokens');
		expect(currentLink('/principals/7/tokens', principal(6, true))).toBe('/principals');
	});

	it('is none on a page that the header has no link to', () => {
		expect(currentLink('/sign-in', null)).toBeNull();
		expect(currentLink('/none', principal(6))).toBeNull();
	});
});
