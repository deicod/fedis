<script lang="ts">
  import { tick } from "svelte";
  import { Connection } from "../api/connection.svelte.ts";
  import Loading from "../parts/Loading.svelte";
  import { comeBack, enter, follow, last } from "./acting.ts";
  import { entries } from "./entries.ts";
  import Failed from "./Failed.svelte";
  import * as moving from "./moving.ts";
  import Notice from "./Notice.svelte";
  import { notices } from "./notices.svelte.ts";
  import Pages from "./Pages.svelte";
  import { open, setApi } from "./places.svelte.ts";
  import { preferences } from "./preferences.svelte.ts";
  import { shell } from "../words/shell.ts";
  import Shortcuts from "./Shortcuts.svelte";
  import { listen, type Shortcut } from "./shortcuts.ts";

  const api = setApi(new Connection());
  api.onrights = async (changed) => {
    // The words are only needed now. Without them the settings still tell.
    const text = await import("../words/rights.ts").then(
      ({ explainRights }) => explainRights(changed),
      () => shell().rights(changed.profile),
    );
    // The page may begin again and close every notice.
    await tick();
    notices.show(text);
  };
  // Fetch the code of the page while the server says who is asking.
  open(location.pathname + location.search, last() ? "member" : "visitor");
  // Pages wait for the answer. A read before it would be a visitor's.
  const started = enter(api).then(() => api.store);

  let help = $state(false);
  const go = (name: "home" | "search" | "inbox" | "write") => ({
    name,
    run: () => location.assign(entries[name]),
  });
  const shortcuts: Shortcut[] = [
    { name: "next", keys: ["j"], held: true, run: () => moving.move(1) },
    { name: "previous", keys: ["k"], held: true, run: () => moving.move(-1) },
    { name: "open", keys: ["o", "Enter"], run: moving.openPost },
    { name: "reply", keys: ["r"], run: moving.act },
    { name: "quote", keys: ["q"], run: moving.act },
    { name: "boost", keys: ["b"], run: moving.act },
    { name: "like", keys: ["f"], run: moving.act },
    { ...go("home"), keys: ["g h"] },
    { ...go("search"), keys: ["s", "/"] },
    { ...go("inbox"), keys: ["g n"] },
    { ...go("write"), keys: ["n"] },
    { name: "undo", keys: ["u"], run: notices.undo },
    { name: "shortcuts", keys: ["?"], run: () => (help = true) },
  ];

  $effect(() => {
    const { documentElement: page } = document;
    page.lang = preferences.language;
    page.style.colorScheme =
      preferences.scheme === "system" ? "" : preferences.scheme;
  });
</script>

<svelte:window
  onkeydown={listen(shortcuts)}
  onstorage={(event) =>
    started.then(
      () => follow(api, event),
      () => {},
    )}
  onpageshow={(event) => comeBack(api, event)}
/>
<svelte:document onfocusin={moving.follow} />

{#await started}
  <main><Loading /></main>
{:then first}
  <!-- Nothing on screen outlives the profile it was loaded for. -->
  {#key api.store}
    <Pages changed={api.store !== first} onshortcuts={() => (help = true)} />
  {/key}
  <Notice />
{:catch error}
  <main><Failed {error} /></main>
{/await}

{#if help}
  <Shortcuts {shortcuts} onclose={() => (help = false)} />
{/if}

<style>
  main {
    max-inline-size: 38rem;
    padding: var(--space-6) var(--space-4);
  }

  @media (width >= 48rem) {
    main {
      margin-inline-start: var(--rail);
    }
  }
</style>
