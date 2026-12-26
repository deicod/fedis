import { onDestroy, tick } from "svelte";
import { Failure, isFailure } from "../api/failure.ts";
import { getPlace } from "../shell/places.svelte.ts";
import { preferences } from "../shell/preferences.svelte.ts";
import { explain } from "../words/failures.ts";

interface Texts {
  /** Fedis did not accept the credential or the login is too old. */
  denied: string;
  /** A value that Fedis tells apart from a login that is too old */
  refused?: string;
  /** The browser or the person gave up. */
  cancelled?: string;
  /** What it is about is not there any more. */
  missing?: string;
}

/**
 * The steps of a form, one at a time. A refused value belongs to its field,
 * everything else to the form. Create it with the component whose end cancels it.
 */
export class Attempt {
  problem = $state.raw<{ text: string; field: boolean }>();
  #running = $state.raw<AbortController>();
  readonly #left = getPlace().signal;
  readonly #form: () => HTMLElement | undefined;

  constructor(form: () => HTMLElement | undefined) {
    this.#form = form;
    onDestroy(() => this.cancel());
  }

  get running(): boolean {
    return !!this.#running;
  }

  /** What is wrong with the value of the field */
  get refused(): string | undefined {
    return this.problem?.field ? this.problem.text : undefined;
  }

  cancel(): void {
    this.#running?.abort();
    this.#running = undefined;
    this.problem = undefined;
  }

  /** Whether the step is done. `field` says that a denial is about the value. */
  async run(
    work: (options: { signal: AbortSignal }) => Promise<void>,
    texts: Texts & { field?: boolean },
  ): Promise<boolean> {
    if (this.#running) return false;
    const mine = (this.#running = new AbortController());
    const signal = AbortSignal.any([this.#left, mine.signal]);
    this.problem = undefined;
    try {
      await work({ signal });
      return true;
    } catch (error) {
      // The person left, chose another way or signed out in another tab.
      if (signal.aborted || (error as Error).name === "AbortError")
        return false;
      this.problem = this.#explain(error, texts);
      await tick();
      this.#form()?.querySelector<HTMLInputElement>("[aria-invalid]")?.select();
      return false;
    } finally {
      if (this.#running === mine) this.#running = undefined;
    }
  }

  #explain(error: unknown, texts: Texts & { field?: boolean }) {
    if (isFailure(error, "denied")) {
      return { text: texts.denied, field: texts.field ?? false };
    }
    if (isFailure(error, "refused") && texts.refused) {
      return { text: texts.refused, field: true };
    }
    if (isFailure(error, "missing") && texts.missing) {
      return { text: texts.missing, field: false };
    }
    if (error instanceof Failure) {
      return { text: explain(error, preferences.language), field: false };
    }
    if (error instanceof DOMException && texts.cancelled) {
      return { text: texts.cancelled, field: false };
    }
    throw error;
  }
}
