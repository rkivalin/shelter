import { describe, expect, it } from 'vitest';
import { afterDeleting, repositoriesPath } from './repositories.js';

describe('repositoriesPath', () => {
	it('asks for what the list has', () => {
		expect(repositoriesPath({ search: 'a b', namespace: 3, after: 'team/app', limit: 10 })).toBe(
			'/api/v1/repositories?search=a+b&namespace=3&after=team%2Fapp&limit=10'
		);
	});

	it('leaves out what is empty', () => {
		expect(repositoriesPath({ search: '', namespace: undefined })).toBe('/api/v1/repositories');
	});
});

describe('afterDeleting', () => {
	it('counts the tags and names what no tag does', () => {
		const rest = "and all of its manifests go, also those that no tag names. This can't be undone.";
		expect(afterDeleting(12)).toBe(`Its 12 tags ${rest}`);
		expect(afterDeleting(1)).toBe(`Its tag ${rest}`);
	});

	it('tells of a repository without tags', () => {
		expect(afterDeleting(0)).toBe("It has no tags. All of its manifests go. This can't be undone.");
	});
});
