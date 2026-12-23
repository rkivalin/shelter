import type { Phrase } from './phrase.js';

/**
 * What the last action did, for the line under the header. It stays until
 * the next action or the next page.
 */
export class Status {
	#said = $state.raw<Phrase | null>(null);
	/** What the line said when the browser last set out for a page. */
	#before: Phrase | null = null;

	/** What the line says, or `null` for nothing. */
	get said(): Phrase | null {
		return this.#said;
	}

	/**
	 * Says what an action did. An action that leads to another page says it
	 * once that page shows.
	 */
	say(phrase: Phrase): void {
		this.#said = phrase;
	}

	/** Empties the line, as whatever begins another action does first. */
	clear(): void {
		this.#said = null;
	}

	/** Tells the line that the browser sets out for a page, which takes a while to come. */
	leaving(): void {
		this.#before = this.#said;
	}

	/**
	 * Tells the line that the browser went from the path `from` to the path
	 * `to`: it keeps what it says where both are one page, as when only the
	 * search in the address changed, and what an action said while the page was
	 * on its way.
	 */
	moved(from: string | undefined, to: string | undefined): void {
		if (from !== to && this.#said === this.#before) {
			this.clear();
		}
	}
}

/** The status line of the UI, which every page shows. */
export const status = new Status();
