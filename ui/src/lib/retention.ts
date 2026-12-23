// The retention rules of a namespace as the editor holds them, with every
// field a person may leave empty, and as the API takes them.

import type { FieldError, Rules } from './types.js';

/** A rule that keeps tags, as the editor holds it. */
export interface RuleDraft {
	/** What tells the rule from the others, wherever it is among them. */
	id: number;
	pattern: string;
	/** How many of the matching tags the rule keeps, as it was typed, or empty for all of them. */
	mostRecent: string;
	/** The age up to which the rule keeps a tag, or empty for any age. */
	youngerThan: string;
}

/** Retention rules as the editor holds them. */
export interface RulesDraft {
	/** Whether rules say which tags stay, rather than every tag staying. */
	keepSome: boolean;
	keep: RuleDraft[];
	/** Whether manifests that no tag names are deleted. */
	deleteUntagged: boolean;
	untaggedAfter: string;
}

/** The fields of a rule, and what the editor calls them. */
export const LABELS = {
	pattern: 'Pattern',
	mostRecent: 'Most recent',
	youngerThan: 'Younger than'
};

/** The name of a field of a rule. */
export type RuleField = keyof typeof LABELS;

/** What the editor suggests for how long an untagged manifest stays. */
export const UNTAGGED_AFTER = '24h';

/** The highest number of tags that a rule can say it keeps. */
const MOST = 2 ** 32 - 1;

let lastId = 0;

/** A rule that keeps the tags `pattern` matches, with no condition yet. */
export function newRule(pattern = ''): RuleDraft {
	lastId += 1;
	return { id: lastId, pattern, mostRecent: '', youngerThan: '' };
}

/** The editor's form of the `rules` that the API answered. */
export function draftOf(rules: Rules): RulesDraft {
	return {
		keepSome: rules.keep !== undefined,
		keep: (rules.keep ?? []).map((rule) => ({
			...newRule(rule.pattern),
			mostRecent: rule.most_recent?.toString() ?? '',
			youngerThan: rule.younger_than ?? ''
		})),
		deleteUntagged: rules.delete_untagged_after !== undefined,
		untaggedAfter: rules.delete_untagged_after ?? UNTAGGED_AFTER
	};
}

/** The number that a person typed, if it is one that a rule can have. */
function countOf(typed: string): number | null {
	const count = /^\d+$/.test(typed.trim()) ? Number(typed) : 0;
	return count >= 1 && count <= MOST ? count : null;
}

/**
 * The rules that `draft` stands for, as the API takes them. A field left
 * empty sets nothing, and neither does one that {@link check} finds wrong.
 * A pattern is taken as it was typed.
 */
export function rulesOf(draft: RulesDraft): Rules {
	const rules: Rules = {};
	if (draft.keepSome) {
		rules.keep = draft.keep.map((rule) => {
			const mostRecent = countOf(rule.mostRecent);
			const youngerThan = rule.youngerThan.trim();
			return {
				pattern: rule.pattern,
				...(mostRecent === null ? {} : { most_recent: mostRecent }),
				...(youngerThan === '' ? {} : { younger_than: youngerThan })
			};
		});
	}
	if (draft.deleteUntagged) {
		rules.delete_untagged_after = draft.untaggedAfter.trim();
	}
	return rules;
}

/**
 * Whether `draft` says anything else than the `stored` rules. What
 * {@link check} finds wrong does, as no stored rules have it.
 */
export function isChanged(draft: RulesDraft, stored: Rules): boolean {
	return (
		JSON.stringify(rulesOf(draft)) !== JSON.stringify(rulesOf(draftOf(stored))) ||
		Object.keys(check(draft)).length > 0
	);
}

/** Whether `rules` can delete anything, now or later. */
export function canDelete(rules: Rules): boolean {
	return rules.keep !== undefined || rules.delete_untagged_after !== undefined;
}

/**
 * What is wrong with the fields of a draft, in words for the person who
 * filled them, by {@link keyOf} for a field of a rule, `untaggedAfter` for
 * the age of the untagged manifests, and `keep` for the list of the rules.
 */
export type Errors = Record<string, string>;

/** The key in {@link Errors} of the field `name` of `rule`. */
export function keyOf(rule: RuleDraft, name: RuleField): string {
	return `${rule.id}.${name}`;
}

/** How many fields `errors` is about, without the list of the rules, which isn't one. */
export function fieldsIn(errors: Errors): number {
	return Object.keys(errors).filter((key) => key !== 'keep').length;
}

/** `errors` without what they say of `rule`, and of the list that it is in. */
export function without(errors: Errors, rule: RuleDraft): Errors {
	const kept = ([key]: [string, string]) => key !== 'keep' && !key.startsWith(`${rule.id}.`);
	return Object.fromEntries(Object.entries(errors).filter(kept));
}

/** What is wrong with `draft` that {@link rulesOf} can't put into rules for the API to refuse. */
export function check(draft: RulesDraft): Errors {
	if (!draft.keepSome) {
		return {};
	}
	if (draft.keep.length === 0) {
		return { keep: 'Without a rule no tag would stay. Add one, or keep every tag.' };
	}
	const wrong = draft.keep.filter(
		(rule) => rule.mostRecent.trim() !== '' && countOf(rule.mostRecent) === null
	);
	return Object.fromEntries(
		wrong.map((rule) => {
			const high = /^\d+$/.test(rule.mostRecent.trim()) && Number(rule.mostRecent) > MOST;
			const words = high ? `write a number up to ${MOST}` : 'write a number from 1 on';
			return [keyOf(rule, 'mostRecent'), `${LABELS.mostRecent}: ${words}`];
		})
	);
}

const FIELDS: Record<string, RuleField | undefined> = {
	pattern: 'pattern',
	most_recent: 'mostRecent',
	younger_than: 'youngerThan'
};

/**
 * What the API found wrong with the rules of `draft`, by field. An entry
 * about something that the draft doesn't have is left out.
 */
export function errorsOf(draft: RulesDraft, entries: readonly FieldError[]): Errors {
	const errors: Errors = {};
	for (const { rule: number, field, message } of entries) {
		const name = FIELDS[field];
		const rule = number === undefined ? undefined : draft.keep[number - 1];
		if (name !== undefined && rule !== undefined) {
			errors[keyOf(rule, name)] = `${LABELS[name]}: ${wordsOf(field, message)}`;
		} else if (field === 'delete_untagged_after') {
			const words = wordsOf(field, message);
			errors.untaggedAfter = words.slice(0, 1).toUpperCase() + words.slice(1);
		} else if (field === 'keep') {
			errors.keep = `${message.replace(/^keep has/, 'There are')}. Remove some.`;
		}
	}
	return errors;
}

/** The `message` of the API about `field`, without the name that the API has for it. */
function wordsOf(field: string, message: string): string {
	const words = message.replace(`${field}: `, '').replace(/^the pattern is /, '');
	const lines = words.split('\n');
	const last = lines.findLastIndex((line) => line.startsWith('error: '));
	if (last < 1) {
		return words;
	}
	// The regex crate repeats the pattern, indented by 4 spaces, with a line
	// of carets under what is wrong before the line that says what.
	const at = lines[last - 1].search(/\^+$/) - 3;
	const where = at > 0 ? ` (at character ${at})` : '';
	return lines[last].slice('error: '.length) + where;
}
