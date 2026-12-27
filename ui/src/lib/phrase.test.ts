import { describe, expect, it } from 'vitest';
import { listed, named, namespaceNamed, parts, pieces } from './phrase.js';

describe('namespaceNamed', () => {
	it('names the root namespace, whose prefix is empty', () => {
		expect(namespaceNamed('')).toEqual({ name: '(root)', code: true });
		expect(namespaceNamed('team/')).toEqual({ name: 'team/', code: true });
	});
});

describe('listed', () => {
	it('puts words between the names', () => {
		const [a, b, c] = ['a', 'b', 'c'].map(named);
		expect(listed([])).toEqual([]);
		expect(listed([a])).toEqual([a]);
		expect(listed([a, b])).toEqual([a, ' and ', b]);
		expect(listed([a, b, c])).toEqual([a, ', ', b, ' and ', c]);
	});
});

describe('parts', () => {
	it('gives a name the punctuation that follows it', () => {
		expect(parts(['Delete ', named('ci'), '?'])).toEqual([
			'Delete ',
			{ name: 'ci', after: '?' },
			''
		]);
		expect(parts([named('ci'), ' may still pull ', named('web'), '. You'])).toEqual([
			{ name: 'ci', after: '' },
			' may still pull ',
			{ name: 'web', after: '.' },
			' You'
		]);
	});

	it('leaves the words that follow no name alone', () => {
		expect(parts(['Signed', 'out'])).toEqual(['Signed', 'out']);
		expect(parts([named('a'), named('b')])).toEqual([
			{ name: 'a', after: '' },
			{ name: 'b', after: '' }
		]);
	});
});

describe('pieces', () => {
	it('breaks a name after its separators only', () => {
		expect(pieces('team/web-app')).toEqual(['team/', 'web-', 'app']);
		expect(pieces('v1.2:rc_1')).toEqual(['v1.', '2:', 'rc_', '1']);
		expect(pieces('dave@example.com')).toEqual(['dave@example.', 'com']);
		expect(pieces('deploy')).toEqual(['deploy']);
		expect(pieces('')).toEqual([]);
	});

	it('keeps the hyphens of a flag with its name', () => {
		expect(pieces('--username')).toEqual(['--username']);
		expect(pieces('--password-stdin')).toEqual(['--password-', 'stdin']);
		expect(pieces('-u')).toEqual(['-u']);
	});

	it('loses nothing of a name', () => {
		for (const name of [
			'/',
			'-',
			'--',
			'--a',
			'--a.b',
			'a//b..c:',
			'__a',
			'with a space',
			'ünïcode/ñ'
		]) {
			expect(pieces(name).join(''), name).toBe(name);
		}
	});
});
