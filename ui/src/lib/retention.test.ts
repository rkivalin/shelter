import { describe, expect, it } from 'vitest';
import { draftOf, newRule, rulesOf, sameRules } from './retention.js';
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
		draft.keep.push(newRule('^main$'), {
			pattern: ' x ',
			mostRecent: null,
			youngerThan: ' 7d '
		});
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

describe('sameRules', () => {
	it('compares rules as the API stores them', () => {
		expect(sameRules(RULES, structuredClone(RULES))).toBe(true);
		expect(sameRules({ delete_untagged_after: '24h' }, { delete_untagged_after: ' 24h' })).toBe(
			true
		);
		expect(sameRules({}, { keep: [] })).toBe(false);
		expect(sameRules(RULES, { ...RULES, delete_untagged_after: '48h' })).toBe(false);
	});
});
