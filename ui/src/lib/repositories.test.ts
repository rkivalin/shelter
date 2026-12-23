import { describe, expect, it } from 'vitest';
import { repositoriesPath } from './repositories.js';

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
