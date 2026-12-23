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

  show(text: string, undo?: () => void): void {
    this.current = { text, undo };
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
