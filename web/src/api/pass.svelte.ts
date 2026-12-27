import type { Store } from "./store.ts";

/** The bearer for staff work in this tab and when it ends */
export class Pass {
  bearer = $state<string>();
  /** In milliseconds. Fedis can end it earlier. */
  ends = $state(0);

  begin(bearer: string, seconds: number): void {
    this.bearer = bearer;
    this.ends = Date.now() + seconds * 1000;
  }

  end(): void {
    this.bearer = undefined;
  }
}

/** Another profile, a sign-in and a sign-out bring another store. */
const passes = new WeakMap<Store, Pass>();

/** Nobody else finds the bearer here. */
export function passOf(store: Store): Pass {
  let pass = passes.get(store);
  if (!pass) passes.set(store, (pass = new Pass()));
  return pass;
}
