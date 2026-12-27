// Plain text that someone wrote for the pages of the UI, such as the banner
// of the configuration: a URL in it is a link, a line break starts a new
// line, and nothing else in it is markup.

/** A piece of a line of such a text: words, or a URL that links to `href`. */
export interface Piece {
	text: string;
	href?: string;
}

/**
 * A URL. It ends at a character that turns the direction of writing, which
 * would make it read as another one than it leads to.
 */
const URL_PATTERN = /\bhttps?:\/\/[^\s<>"\u061c\u200e\u200f\u202a-\u202e\u2066-\u2069]+/gi;

const TRAILING = '.,:;!?\'"';

/** The lines of `text`, each in pieces, with its URLs as links. */
export function linesOf(text: string): Piece[][] {
	return text.split(/\r?\n/).map(linked);
}

/**
 * `line` in pieces, with the http and https URLs in it as links.
 * Punctuation at the end of a URL, such as the period of the sentence that
 * it ends or the parenthesis around it, stays in the text.
 */
export function linked(line: string): Piece[] {
	const pieces: Piece[] = [];
	let from = 0;
	for (const match of line.matchAll(URL_PATTERN)) {
		const url = trimmed(match[0]);
		const href = parsed(url);
		if (href === null) {
			continue;
		}
		if (match.index > from) {
			pieces.push({ text: line.slice(from, match.index) });
		}
		pieces.push({ text: url, href });
		from = match.index + url.length;
	}
	if (from < line.length) {
		pieces.push({ text: line.slice(from) });
	}
	return pieces;
}

/** `url` without the punctuation at its end that belongs to the text around it. */
function trimmed(url: string): string {
	let end = url.length;
	while (end > 0) {
		const last = url[end - 1];
		const kept = url.slice(0, end);
		const closes =
			(last === ')' && unclosed(kept, '(', ')')) || (last === ']' && unclosed(kept, '[', ']'));
		if (!TRAILING.includes(last) && !closes) {
			break;
		}
		end -= 1;
	}
	return url.slice(0, end);
}

/** Whether `text` has more of `close` than of `open`. */
function unclosed(text: string, open: string, close: string): boolean {
	const count = (char: string) => text.split(char).length - 1;
	return count(close) > count(open);
}

/** The address that `url` links to, or null for one that names no host. */
function parsed(url: string): string | null {
	try {
		const address = new URL(url);
		return address.host === '' ? null : address.href;
	} catch {
		return null;
	}
}
