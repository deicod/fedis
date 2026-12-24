import { Failure } from "../api/failure.ts";
import { explain, type Situation } from "../words/failures.ts";
import { preferences } from "./preferences.svelte.ts";

interface Notice {
  text: string;
  undo?: (() => void) | undefined;
}

/**
 * The result of the last step. It stays until it is closed, another one takes
 * its place or the page changes. Nobody has to hurry to undo something.
 */
class Notices {
  current = $state.raw<Notice>();

  show(text: string, undo?: () => void): Notice {
    return (this.current = { text, undo });
  }

  /** Close this notice, unless another one has taken its place. */
  withdraw(notice: Notice): void {
    if (this.current === notice) this.close();
  }

  /** Say why a step failed. One that was cancelled needs no words. */
  fail(error: unknown, situation?: Situation): void {
    if (error instanceof Failure) {
      this.show(explain(error, preferences.language, situation));
    } else if (!(error instanceof DOMException)) {
      throw error;
    }
  }

  close = (): void => {
    this.current = undefined;
  };

  undo = (): void => {
    const undo = this.current?.undo;
    if (!undo) return;
    this.close();
    undo();
  };
}

export const notices = new Notices();
