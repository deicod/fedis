import { createSubscriber } from "svelte/reactivity";

const follow = createSubscriber((update) => {
  const timer = setInterval(update, 30_000);
  return () => clearInterval(timer);
});

/** The current time. Whatever shows it is kept up to date. */
export function now(): number {
  follow();
  return Date.now();
}
