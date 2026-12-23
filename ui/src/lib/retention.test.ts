import { describe, expect, it } from 'vitest';
import {
	canDelete,
	check,
	draftOf,
	errorsOf,
	fieldsIn,
	isChanged,
	keyOf,
	newRule,
	rulesOf,
	without,
	type RulesDraft
} from './retention.js';
import type { Rules } from './types.js';

const RULES: Rules = {
	keep: [
		{ pattern: '^latest$' },
		{ pattern: '^[0-9a-f]{7}$', most_recent: 5 },
		{ pattern: '^v\\d+', younger_than: '180d' }
	],
	delete_untagged_after: '24h'
};

describe('draftOf and rulesOf', () => {
	it('give back the rules they were given', () => {
		expect(rulesOf(draftOf(RULES))).toEqual(RULES);
		expect(rulesOf(draftOf({}))).toEqual({});
		expect(rulesOf(draftOf({ keep: [] }))).toEqual({ keep: [] });
	});

	it('leave out what a person left empty', () => {
		const draft = draftOf({});
		expect(draft.keepSome).toBe(false);
		expect(draft.deleteUntagged).toBe(false);
		draft.keepSome = true;
		draft.keep.push(newRule('^main$'), { ...newRule(' x '), youngerThan: ' 7d ' });
		expect(rulesOf(draft)).toEqual({
			keep: [{ pattern: '^main$' }, { pattern: ' x ', younger_than: '7d' }]
		});
		draft.deleteUntagged = true;
		draft.untaggedAfter = ' 2d';
		expect(rulesOf(draft).delete_untagged_after).toBe('2d');
	});

	it('keeps the rules of a draft that a person switched off', () => {
		const draft = draftOf(RULES);
		draft.keepSome = false;
		draft.deleteUntagged = false;
		expect(rulesOf(draft)).toEqual({});
		draft.keepSome = true;
		expect(rulesOf(draft).keep).toEqual(RULES.keep);
	});
});

/** The rules of `RULES` with `mostRecent` typed into the second of them. */
function typing(mostRecent: string): RulesDraft {
	const draft = draftOf(RULES);
	draft.keep[1].mostRecent = mostRecent;
	return draft;
}

describe('isChanged', () => {
	it('compares a draft with the rules as the API stores them', () => {
		expect(isChanged(draftOf(RULES), RULES)).toBe(false);
		const spaced = typing(' 5 ');
		spaced.untaggedAfter = ' 24h';
		expect(isChanged(spaced, RULES)).toBe(false);
		expect(isChanged(typing('6'), RULES)).toBe(true);
		const answered: Rules = {
			delete_untagged_after: '24h',
			keep: [{ younger_than: '30d', most_recent: 5, pattern: '^v' }]
		};
		expect(isChanged(draftOf(answered), answered)).toBe(false);
		expect(isChanged(draftOf({}), { keep: [] })).toBe(true);
	});

	it('takes what no rule can have for a change', () => {
		const draft = draftOf(RULES);
		draft.keep[0].mostRecent = 'some';
		expect(rulesOf(draft)).toEqual(RULES);
		expect(isChanged(draft, RULES)).toBe(true);
	});

	it('leaves out what is switched off', () => {
		const draft = draftOf({});
		draft.keep.push(newRule('^main$'));
		draft.untaggedAfter = '7d';
		expect(isChanged(draft, {})).toBe(false);
	});
});

describe('canDelete', () => {
	it('tells rules that keep everything from the others', () => {
		expect(canDelete({})).toBe(false);
		expect(canDelete({ keep: [{ pattern: '' }] })).toBe(true);
		expect(canDelete({ delete_untagged_after: '24h' })).toBe(true);
	});
});

describe('check', () => {
	it('finds a count that is no number from 1 on', () => {
		for (const typed of ['0', '-1', '1.5', '1e3', 'ten', '5 tags']) {
			const draft = typing(typed);
			expect(check(draft), typed).toEqual({
				[keyOf(draft.keep[1], 'mostRecent')]: 'Most recent: write a number from 1 on'
			});
			expect(rulesOf(draft).keep?.[1], typed).toEqual({ pattern: '^[0-9a-f]{7}$' });
		}
		for (const typed of ['', ' ', '1', ' 12 ', '4294967295']) {
			expect(check(typing(typed)), typed).toEqual({});
		}
	});

	it('finds a count that is higher than the API takes', () => {
		const draft = typing('4294967296');
		expect(Object.values(check(draft))).toEqual(['Most recent: write a number up to 4294967295']);
	});

	it('finds rules that would keep no tag, for they are none', () => {
		const draft = draftOf({ keep: [] });
		expect(check(draft)).toEqual({
			keep: 'Without a rule no tag would stay. Add one, or keep every tag.'
		});
		expect(fieldsIn(check(draft))).toBe(0);
		draft.keepSome = false;
		expect(check(draft)).toEqual({});
	});
});

describe('errorsOf', () => {
	/** What the page says of `message` about `field` of the second rule of `RULES`. */
	function said(field: string, message: string): string {
		const draft = draftOf(RULES);
		const errors = errorsOf(draft, [{ rule: 2, field, message }]);
		expect(Object.keys(errors)).toHaveLength(1);
		return Object.values(errors)[0];
	}

	it('puts each entry at its field, in the words of the page', () => {
		const draft = draftOf(RULES);
		const age = 'expected a duration such as "90m", "6h" or "2d"';
		const errors = errorsOf(draft, [
			{ rule: 1, field: 'pattern', message: 'the pattern is longer than 1000 bytes' },
			{ rule: 3, field: 'younger_than', message: `younger_than: ${age}` },
			{ field: 'delete_untagged_after', message: `delete_untagged_after: ${age}` }
		]);
		expect(errors).toEqual({
			[keyOf(draft.keep[0], 'pattern')]: 'Pattern: longer than 1000 bytes',
			[keyOf(draft.keep[2], 'youngerThan')]: `Younger than: ${age}`,
			untaggedAfter: 'Expected a duration such as "90m", "6h" or "2d"'
		});
		expect(fieldsIn(errors)).toBe(3);
	});

	it('says in a line why a pattern is no regular expression, and where', () => {
		const refused = (...lines: string[]) =>
			said(
				'pattern',
				['the pattern is not a regular expression: regex parse error:', ...lines].join('\n')
			);
		expect(refused('    ^v(\\d+', '      ^', 'error: unclosed group')).toBe(
			'Pattern: unclosed group (at character 3)'
		);
		expect(
			refused('    (?P<a>x)(?P<a>y)', '        ^       ^', 'error: duplicate capture group name')
		).toBe('Pattern: duplicate capture group name (at character 13)');
		expect(refused('error: something new')).toBe('Pattern: something new');
		expect(said('pattern', 'the pattern is too large once it is compiled')).toBe(
			'Pattern: too large once it is compiled'
		);
	});

	it('says that there are too many rules', () => {
		const draft = draftOf(RULES);
		const errors = errorsOf(draft, [{ field: 'keep', message: 'keep has more than 100 rules' }]);
		expect(errors).toEqual({ keep: 'There are more than 100 rules. Remove some.' });
	});

	it('leaves out what the draft has no field for', () => {
		const draft = draftOf(RULES);
		expect(
			errorsOf(draft, [
				{ rule: 4, field: 'pattern', message: 'x' },
				{ rule: 1, field: 'color', message: 'x' }
			])
		).toEqual({});
	});
});

describe('without', () => {
	it('drops the errors of one rule and keeps those of the others with theirs', () => {
		const draft = draftOf(RULES);
		const [, second, third] = draft.keep;
		const errors = {
			keep: 'too many',
			[keyOf(second, 'pattern')]: 'a',
			[keyOf(third, 'pattern')]: 'b',
			untaggedAfter: 'c'
		};
		expect(without(errors, second)).toEqual({ [keyOf(third, 'pattern')]: 'b', untaggedAfter: 'c' });
	});

	it('tells a rule from one whose id begins with its own', () => {
		const errors = { '1.pattern': 'a', '10.pattern': 'b' };
		expect(without(errors, { ...newRule(), id: 1 })).toEqual({ '10.pattern': 'b' });
	});
});
