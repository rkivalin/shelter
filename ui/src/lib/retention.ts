// The retention rules of a namespace as the editor holds them, with every
// field a person may leave empty, and as the API takes them.

import type { Rules } from './types.js';

/** A rule that keeps tags, as the editor holds it. */
export interface RuleDraft {
	pattern: string;
	/** How many of the matching tags the rule keeps, or `null` for all of them. */
	mostRecent: number | null;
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

/** What the editor suggests for how long an untagged manifest stays. */
export const UNTAGGED_AFTER = '24h';

/** A rule that keeps the tags `pattern` matches, with no condition yet. */
export function newRule(pattern = ''): RuleDraft {
	return { pattern, mostRecent: null, youngerThan: '' };
}

/** The editor's form of the `rules` that the API answered. */
export function draftOf(rules: Rules): RulesDraft {
	return {
		keepSome: rules.keep !== undefined,
		keep: (rules.keep ?? []).map((rule) => ({
			pattern: rule.pattern,
			mostRecent: rule.most_recent ?? null,
			youngerThan: rule.younger_than ?? ''
		})),
		deleteUntagged: rules.delete_untagged_after !== undefined,
		untaggedAfter: rules.delete_untagged_after ?? UNTAGGED_AFTER
	};
}

/**
 * The rules that `draft` stands for, as the API takes them. A field left
 * empty sets nothing, and a pattern is taken as it was typed.
 */
export function rulesOf(draft: RulesDraft): Rules {
	const rules: Rules = {};
	if (draft.keepSome) {
		rules.keep = draft.keep.map((rule) => {
			const youngerThan = rule.youngerThan.trim();
			return {
				pattern: rule.pattern,
				...(typeof rule.mostRecent === 'number' && Number.isFinite(rule.mostRecent)
					? { most_recent: rule.mostRecent }
					: {}),
				...(youngerThan === '' ? {} : { younger_than: youngerThan })
			};
		});
	}
	if (draft.deleteUntagged) {
		rules.delete_untagged_after = draft.untaggedAfter.trim();
	}
	return rules;
}

/** Whether two sets of rules say the same, as the API would store them. */
export function sameRules(a: Rules, b: Rules): boolean {
	return JSON.stringify(rulesOf(draftOf(a))) === JSON.stringify(rulesOf(draftOf(b)));
}
