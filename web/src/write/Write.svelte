<script lang="ts">
  import { tick } from "svelte";
  import { Failure } from "../api/failure.ts";
  import { post, relationships, source } from "../api/reading.ts";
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
  import LeftBehind from "./LeftBehind.svelte";

  /**
   * The address says which post to answer, to quote or to edit. Another draft stays until
   * somebody gives it up.
   */
  const api = getApi();
  const { store } = api;
  const place = getPlace();
  const { address, signal } = place;
  const draft = getDraft(api);
  const { searchParams } = new URL(address, location.origin);
  const act =
    (["reply", "edit"] as const).find((name) => searchParams.has(name)) ??
    "quote";
  const target = searchParams.get(act);
  let step = $state<"loading" | "asking" | "writing">("loading");
  let error = $state<string>();

  if (draft.outdated) draft.clear();
  // Until somebody writes, the address alone decides.
  if (!target) {
    if (draft.empty && (draft.reply || draft.quoted || draft.edits)) {
      draft.clear();
    }
    step = "writing";
  } else {
    store.hold(() => ({ posts: [target] }), signal);
    const begun = {
      ...{ reply: draft.reply, quote: draft.quoted, edit: draft.edits },
    }[act];
    if (draft.empty) void begin(target);
    else step = begun?.id === target ? "writing" : "asking";
  }

  async function begin(id: string) {
    step = "loading";
    try {
      // An edit begins with the latest version.
      if (act === "edit" || !store.post(id)) await post(api, id, { signal });
      const found = store.post(id)!;
      const original = found.reblog ? store.post(found.reblog)! : found;
      const { account, visibility } = original;
      if (act === "edit") {
        // A version that arrives after this one counts as newer.
        const text = await source(api, original.id, { signal });
        draft.edit(original, text);
      } else if (act === "quote") {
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
        const { acct } = api.session!.acting!.account;
        error = explain(failure, preferences.language, { profile: acct });
      }
    }
  }
</script>

{#if step === "writing"}
  <Composer />
  <LeftBehind />
{:else}
  <Title text={shell().write} />
  {#if error}
    <Empty text={error} />
  {:else if step === "loading"}
    <Loading />
  {:else}
    <Ask
      title={writing().replace}
      text={writing()[
        (
          {
            reply: "replaceWithReply",
            quote: "replaceWithQuote",
            edit: "replaceWithEdit",
          } as const
        )[act]
      ]}
      yes={writing().useShared}
      no={writing().keepDraft}
      onyes={() => begin(target!)}
      onclose={() => step === "asking" && location.replace(entries.write)}
    />
  {/if}
{/if}
