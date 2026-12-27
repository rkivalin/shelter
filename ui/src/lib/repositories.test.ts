import { describe, expect, it } from 'vitest';
import { afterDeleting, descriptionLength, firstLine, repositoriesPath } from './repositories.js';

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

describe('firstLine', () => {
	it('gives the text up to its first line break', () => {
		expect(firstLine('The app.\n\nAnd more.\nAnd more.')).toBe('The app.');
		expect(firstLine('The app.')).toBe('The app.');
		expect(firstLine('')).toBe('');
	});
});

describe('descriptionLength', () => {
	it('counts the characters as the API does', () => {
		expect(descriptionLength('')).toBe(0);
		expect(descriptionLength('The app.\n\n\tAnd more')).toBe(19);
		expect(descriptionLength('naïve 日本 🚢🚢')).toBe(11);
		expect(descriptionLength('👩‍🚀')).toBe(3);
	});

	it('leaves out the white space at both ends, as the API takes it away', () => {
		expect(descriptionLength(' \n\t\u00a0\u3000')).toBe(0);
		expect(descriptionLength(' \n🚢 of\u2028the line\n\n ')).toBe(13);
		// JavaScript trims this one, and the API doesn't.
		expect(descriptionLength('\ufeffapp\ufeff')).toBe(5);
	});
});
