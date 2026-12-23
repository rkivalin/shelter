/** Asks whether the page may be left, and gives the answer: `true` once its changes are discarded. */
type Asks = () => Promise<boolean>;

/** The changes on a page that leaving it would lose. */
export class Unsaved {
	#asks: Asks | null = null;

	/**
	 * Registers the changes of a page, with what asks about them. The
	 * function that it gives takes them back, once they are saved or discarded.
	 */
	register(asks: Asks): () => void {
		this.#asks = asks;
		return () => {
			if (this.#asks === asks) {
				this.#asks = null;
			}
		};
	}

	/** Whether the page may be left, for what leaves it other than by a link or the history. */
	async mayLeave(): Promise<boolean> {
		return this.#asks === null || this.#asks();
	}
}

/** The unsaved changes of the page that shows. */
export const unsaved = new Unsaved();
