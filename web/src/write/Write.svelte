<script lang="ts">
  import { tick } from "svelte";
  import { Failure } from "../api/failure.ts";
  import { post, relationships } from "../api/reading.ts";
  import Ask from "../parts/Ask.svelte";
  import Empty from "../parts/Empty.svelte";
  import Loading from "../parts/Loading.svelte";
  import { entries } from "../shell/entries.ts";
  import { getApi, getPlace } from "../shell/places.svelte.ts";
  import { preferences } from "../shell/preferences.svelte.ts";
  import Title from "../shell/Title.svelte";
  import { explain } from "../words/failures.ts";
  import { shell } from "../words/shell.ts";
  import { writing } from "../words/writing.ts";
  import Composer from "./Composer.svelte";
  import { getDraft } from "./draft.svelte.ts";

  /**
   * The address says which post to answer or to quote. Another draft stays until somebody
   * gives it up.
   */
  const api = getApi();
  const { store } = api;
  const place = getPlace();
  const { address, signal } = place;
  const draft = getDraft(api);
  const { searchParams } = new URL(address, location.origin);
  const quoting = !searchParams.has("reply");
  const target = searchParams.get(quoting ? "quote" : "reply");
  let step = $state<"loading" | "asking" | "writing">("loading");
  let error = $state<string>();

  // Until somebody writes, the address alone decides.
  if (!target) {
    if (draft.empty && (draft.reply || draft.quoted)) draft.clear();
    step = "writing";
  } else {
    store.hold(() => ({ posts: [target] }), signal);
    const begun = quoting ? draft.quoted : draft.reply;
    if (draft.empty) void begin(target);
    else step = begun?.id === target ? "writing" : "asking";
  }

  async function begin(id: string) {
    step = "loading";
    try {
      if (!store.post(id)) await post(api, id, { signal });
      const found = store.post(id)!;
      const original = found.reblog ? store.post(found.reblog)! : found;
      const { account, visibility } = original;
      if (quoting) {
        if (signal.aborted) return;
        if (original.quote_approval.current_user === "denied") {
          error = writing().noQuote(store.account(account)!.acct);
          return;
        }
        draft.quote(original);
      } else {
        // Without an answer the reply begins with fewer readers.
        if (visibility === "private" && !store.relationship(account)) {
          await relationships(api, [account], { signal }).catch(() => {});
        }
        if (signal.aborted) return;
        draft.answer(original, store.relationship(account)?.following ?? false);
      }
      step = "writing";
      // The title that had the focus is gone.
      await tick();
      if (document.activeElement === document.body) place.start?.focus();
    } catch (reason) {
      if (!signal.aborted) {
        const failure =
          reason instanceof Failure ? reason : new Failure("unreachable");
        error = explain(failure, preferences.language);
      }
    }
  }
</script>

{#if step === "writing"}
  <Composer />
{:else}
  <Title text={shell().write} />
  {#if error}
    <Empty text={error} />
  {:else if step === "loading"}
    <Loading />
  {:else}
    <Ask
      title={writing().replace}
      text={quoting ? writing().replaceWithQuote : writing().replaceWithReply}
      yes={writing().useShared}
      no={writing().keepDraft}
      onyes={() => begin(target!)}
      onclose={() => step === "asking" && location.replace(entries.write)}
    />
  {/if}
{/if}
