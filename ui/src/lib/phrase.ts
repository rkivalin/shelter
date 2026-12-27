// What the UI says about an action, in the title of a dialog and in the
// status line: words, and the names of what the action is about.

/** A name in a phrase. A `code` one is written as code is, as a prefix is. */
export interface Name {
	name: string;
	code?: boolean;
}

/** Words and names, one after the other, for `Words.svelte` to show. */
export type Phrase = readonly (string | Name)[];

/** The name of a principal or a token in a phrase. */
export function named(name: string): Name {
	return { name };
}

/** What names a repository, a tag or a manifest in a phrase, which is written as code is. */
export function coded(name: string): Name {
	return { name, code: true };
}

/** The name of the namespace with `prefix` in a phrase. */
export function namespaceNamed(prefix: string): Name {
	return coded(prefix === '' ? '(root)' : prefix);
}

/** `names` as a list in words, as in `a, b and c`. */
export function listed(names: readonly Name[]): Phrase {
	return names.flatMap((name, n) => {
		if (n === 0) {
			return [name];
		}
		return [n === names.length - 1 ? ' and ' : ', ', name];
	});
}

/** A name with what follows it up to the next space, such as a question mark. */
interface Followed extends Name {
	after: string;
}

/**
 * The words and the names of `phrase`, with the punctuation after a name
 * taken from the words to the name, so that no line begins with it.
 */
export function parts(phrase: Phrase): (string | Followed)[] {
	const taken = phrase.map((part, n) =>
		n > 0 && typeof part === 'string' && typeof phrase[n - 1] !== 'string' ? part.search(/\s|$/) : 0
	);
	return phrase.map((part, n) => {
		if (typeof part === 'string') {
			return part.slice(taken[n]);
		}
		const next = phrase[n + 1];
		return { ...part, after: typeof next === 'string' ? next.slice(0, taken[n + 1]) : '' };
	});
}

/**
 * `name` in the pieces between which a line may break: after a slash, a
 * hyphen, a period, a colon or an underscore. The hyphens that a flag of a
 * command begins with stay with what follows them.
 */
export function pieces(name: string): string[] {
	return name.match(/^-+[^/\-.:_]+[/\-.:_]*|[^/\-.:_]*[/\-.:_]+|[^/\-.:_]+/g) ?? [];
}
