import { tick } from "svelte";

/** Do what a button asks for and keep the focus in its group if it is gone. */
export async function nearby(
  button: Element,
  step: () => Promise<unknown>,
): Promise<void> {
  const heading = button.closest(".group")?.querySelector("h2");
  await step();
  await tick();
  if (document.activeElement === document.body) {
    heading?.focus({ preventScroll: true });
  }
}
